#include "lyricsview.h"

#include "theme.h"

#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMouseEvent>
#include <QPainter>
#include <QWheelEvent>
#include <QtMath>
#include <algorithm>
#include "resonance-qt/src/bridge.cxxqt.h"

namespace {
constexpr qreal kFeather = 26;       // width of the highlight's soft edge
constexpr int kMainPx = 32, kBgPx = 21, kTrPx = 18, kRoPx = 16;
constexpr qreal kLinePad = 22;       // vertical gap between lines
constexpr qint64 kManualHoldMs = 3500;

QColor withAlpha(QColor c, qreal a) {
    c.setAlphaF(qBound(0.0, a, 1.0));
    return c;
}

} // namespace

LyricsView::LyricsView(Backend *b, QWidget *parent) : QWidget(parent), m_b(b) {
    setMouseTracking(true);
    setFocusPolicy(Qt::NoFocus);
    m_timer.setTimerType(Qt::PreciseTimer);
    m_timer.setInterval(16);
    connect(&m_timer, &QTimer::timeout, this, &LyricsView::tick);
    connect(&Theme::i(), &Theme::changed, this, [this] { updateTimer(); });
    m_glow = Theme::i().glow();
    m_posClock.start();
    m_showTr = m_b->show_translation();
    m_showRo = m_b->show_romanization();
}

void LyricsView::setInset(int px) {
    if (px == m_inset) return;
    m_inset = px;
    layoutLines();
    update();
}

void LyricsView::setDisplay(bool translation, bool romanization) {
    if (m_showTr == translation && m_showRo == romanization) return;
    m_showTr = translation;
    m_showRo = romanization;
    layoutLines();
    update();
}

// ------------------------------------------------------------------- data

void LyricsView::reload() {
    m_state = m_b->lyrics_state();
    m_lines.clear();
    m_synced = false;
    m_activeIdx.clear();
    m_scroll = m_target = 0;
    m_manual = false;
    if (m_state == QLatin1String("ready")) {
        const QJsonObject root = QJsonDocument::fromJson(m_b->lyrics_json().toUtf8()).object();
        m_synced = root.value("synced").toBool();
        const QJsonArray arr = root.value("lines").toArray();
        m_lines.resize(size_t(arr.size()));
        auto readWords = [](const QJsonArray &a, QString &text, std::vector<Word> &out) {
            text.clear();
            for (const QJsonValue &v : a) {
                const QJsonArray w = v.toArray();
                const QString t = w.at(2).toString();
                out.push_back({qint64(w.at(0).toDouble()), qint64(w.at(1).toDouble()), int(text.size()), int(t.size())});
                text += t;
            }
        };
        for (int i = 0; i < arr.size(); ++i) {
            const QJsonObject o = arr.at(i).toObject();
            Line &l = m_lines[size_t(i)];
            l.start = qint64(o.value("s").toDouble());
            l.end = qint64(o.value("e").toDouble());
            l.alignEnd = o.value("end").toBool();
            l.instrumental = o.value("ins").toBool();
            const QJsonArray w = o.value("w").toArray();
            if (!w.isEmpty()) readWords(w, l.text, l.words);
            else l.text = o.value("t").toString();
            l.text = l.text.trimmed().isEmpty() ? QString() : l.text;
            const QJsonArray bg = o.value("bg").toArray();
            if (!bg.isEmpty()) readWords(bg, l.bgText, l.bgWords);
            l.translation = o.value("tr").toString();
            l.romanization = o.value("ro").toString();
            if (!m_synced) l.lit = 1.0;
        }
    } else if (m_state == QLatin1String("loading")) {
        m_status = tr("Looking for lyrics…");
    }
    layoutLines();
    updateTimer();
    update();
}

void LyricsView::setPosition(qint64 ms, bool playing) {
    m_pos = ms;
    m_playing = playing;
    m_posClock.restart();
    if (m_visible) {
        updateTimer();
        if (!m_timer.isActive()) tick();
    }
}

qint64 LyricsView::position() const { return m_playing ? m_pos + qMin<qint64>(m_posClock.elapsed(), 250) : m_pos; }

void LyricsView::setActive(bool on) {
    m_visible = on;
    if (on) m_frameClock.restart();
    updateTimer();
    update();
}

// ----------------------------------------------------------------- layout

void LyricsView::layoutOne(Line &l, qreal width) {
    auto make = [&](const QString &text, int px, bool bold, bool italic, bool end) {
        auto lay = std::make_unique<QTextLayout>(text);
        QFont f = font();
        f.setPixelSize(px);
        f.setWeight(bold ? QFont::Bold : QFont::Medium);
        f.setItalic(italic);
        lay->setFont(f);
        QTextOption o;
        o.setWrapMode(QTextOption::WrapAtWordBoundaryOrAnywhere);
        o.setAlignment(end ? Qt::AlignRight : Qt::AlignLeft);
        lay->setTextOption(o);
        lay->beginLayout();
        qreal y = 0;
        for (;;) {
            QTextLine tl = lay->createLine();
            if (!tl.isValid()) break;
            tl.setLineWidth(width);
            tl.setPosition(QPointF(0, y));
            y += tl.height();
        }
        lay->endLayout();
        return std::make_pair(std::move(lay), y);
    };
    l.main.reset();
    l.bg.reset();
    l.tr.reset();
    l.ro.reset();
    qreal h = 0;
    if (l.instrumental) {
        l.h = 70;
        return;
    }
    if (!l.text.isEmpty()) {
        auto [lay, y] = make(l.text, kMainPx, true, false, l.alignEnd);
        l.main = std::move(lay);
        h += y;
    }
    if (!l.bgText.trimmed().isEmpty()) {
        auto [lay, y] = make(l.bgText.trimmed(), kBgPx, true, true, l.alignEnd);
        l.bg = std::move(lay);
        h += 4 + y;
    }
    if (m_showTr && !l.translation.isEmpty()) {
        auto [lay, y] = make(l.translation, kTrPx, false, false, l.alignEnd);
        l.tr = std::move(lay);
        h += 6 + y;
    }
    if (m_showRo && !l.romanization.isEmpty()) {
        auto [lay, y] = make(l.romanization, kRoPx, false, true, l.alignEnd);
        l.ro = std::move(lay);
        h += 4 + y;
    }
    l.h = h;
}

void LyricsView::layoutLines() {
    const qreal w = contentWidth();
    qreal y = height() * 0.30; // lead-in space above the first line
    for (Line &l : m_lines) {
        layoutOne(l, w);
        l.y = y;
        y += l.h + kLinePad;
    }
    m_total = y + height() * 0.5;
    m_scroll = qBound(0.0, m_scroll, qMax(0.0, m_total - height()));
}

void LyricsView::resizeEvent(QResizeEvent *e) {
    QWidget::resizeEvent(e);
    layoutLines();
}

// -------------------------------------------------------------- animation

void LyricsView::updateTimer() {
    const bool glowMoving = [&] {
        if (m_glow.size() != Theme::i().glow().size()) return true;
        for (int i = 0; i < m_glow.size(); ++i)
            if (m_glow[i] != Theme::i().glow()[i]) return true;
        return false;
    }();
    const bool scrolling = qAbs(m_scroll - m_target) > 0.5;
    const bool need = m_visible && (m_playing || glowMoving || scrolling || m_manual);
    if (need && !m_timer.isActive()) {
        m_frameClock.restart();
        m_timer.start();
    } else if (!need && m_timer.isActive()) {
        m_timer.stop();
    }
}

void LyricsView::tick() {
    const qreal dt = qBound(0.001, m_frameClock.restart() / 1000.0, 0.1);
    if (m_playing) m_time += dt;
    const qint64 pos = position();

    // Glow color transition.
    const QList<QColor> &want = Theme::i().glow();
    if (m_glow.size() != want.size()) m_glow = want;
    const qreal k = 1 - qExp(-dt * 3.0);
    for (int i = 0; i < m_glow.size(); ++i) {
        const QColor &a = m_glow[i];
        const QColor &b = want[i];
        m_glow[i] = QColor::fromRgbF(a.redF() + (b.redF() - a.redF()) * k, a.greenF() + (b.greenF() - a.greenF()) * k,
                                     a.blueF() + (b.blueF() - a.blueF()) * k);
    }

    // Active lines.
    if (m_synced && !m_lines.empty()) {
        const QList<qint32> act = m_b->lyrics_active_lines(pos);
        m_activeIdx = act;
        const qreal f = 1 - qExp(-dt * 10.0);
        int first = act.isEmpty() ? -1 : act.first(), last = act.isEmpty() ? -1 : act.last();
        for (size_t i = 0; i < m_lines.size(); ++i) {
            const bool on = act.contains(int(i));
            Line &l = m_lines[i];
            const qreal target = on ? 1.0 : 0.0;
            if (qAbs(l.lit - target) > 0.002) l.lit += (target - l.lit) * f;
            else l.lit = target;
        }
        if (!m_manual && first >= 0) {
            const Line &a = m_lines[size_t(first)];
            const Line &b = m_lines[size_t(last)];
            const qreal mid = (a.y + b.y + b.h) / 2;
            m_target = qBound(0.0, mid - anchorY(), qMax(0.0, m_total - height()));
        }
    }
    if (m_manual && m_manualClock.elapsed() > kManualHoldMs) m_manual = false;
    const qreal sk = 1 - qExp(-dt * 8.0);
    m_scroll += (m_target - m_scroll) * sk;
    if (qAbs(m_target - m_scroll) < 0.3) m_scroll = m_target;

    update();
    updateTimer();
}

// ------------------------------------------------------------------ paint

void LyricsView::paintGlow(QPainter &p) {
    p.fillRect(rect(), Theme::window());
    if (m_glow.isEmpty()) return;
    // Render a tiny image and let smooth scaling do the blurring.
    const int sw = 160, sh = qMax(60, sw * height() / qMax(1, width()));
    QImage img(sw, sh, QImage::Format_ARGB32_Premultiplied);
    img.fill(Theme::window());
    QPainter g(&img);
    g.setRenderHint(QPainter::Antialiasing);
    g.setPen(Qt::NoPen);
    const int n = m_glow.size();
    for (int i = 0; i < n; ++i) {
        const qreal t = m_time * 0.35 + i * 1.9;
        const QPointF c(sw * (0.5 + 0.42 * qCos(t * 0.63 + i)), sh * (0.5 + 0.40 * qSin(t * 0.51 + i * 2.1)));
        const qreal r = sw * (0.62 + 0.1 * qSin(t * 0.4));
        QRadialGradient rg(c, r);
        rg.setColorAt(0, withAlpha(m_glow[i], 0.62));
        rg.setColorAt(0.55, withAlpha(m_glow[i], 0.24));
        rg.setColorAt(1, withAlpha(m_glow[i], 0.0));
        g.setBrush(rg);
        g.drawRect(img.rect());
    }
    // Keep text readable.
    QLinearGradient shade(0, 0, 0, sh);
    shade.setColorAt(0, QColor(18, 18, 22, 120));
    shade.setColorAt(1, QColor(18, 18, 22, 170));
    g.setBrush(shade);
    g.drawRect(img.rect());
    g.end();
    p.setRenderHint(QPainter::SmoothPixmapTransform);
    p.drawImage(rect(), img);
}

void LyricsView::paintStatus(QPainter &p) {
    QFont f = font();
    p.setPen(Theme::fg(0.85));
    if (m_state == QLatin1String("loading")) {
        f.setPixelSize(20);
        p.setFont(f);
        p.drawText(rect(), Qt::AlignCenter, tr("Looking for lyrics…"));
    } else if (m_state == QLatin1String("missing")) {
        f.setPixelSize(28);
        f.setBold(true);
        p.setFont(f);
        p.drawText(QRect(0, height() / 2 - 70, width(), 50), Qt::AlignCenter, tr("No Lyrics"));
        f.setPixelSize(15);
        f.setBold(false);
        p.setFont(f);
        p.setPen(Theme::dim());
        p.drawText(QRect(60, height() / 2 - 10, width() - 120, 100), Qt::AlignHCenter | Qt::AlignTop | Qt::TextWordWrap,
                   tr("Put a .ttml, .lrc, .elrc, .srt or .txt file with the same name next to the song, or embed lyrics in its tags."));
    } else {
        f.setPixelSize(20);
        p.setFont(f);
        p.setPen(Theme::dim());
        p.drawText(rect(), Qt::AlignCenter, tr("Nothing playing"));
    }
}

void LyricsView::drawLayout(QPainter &p, QTextLayout &lay, const std::vector<Word> &words, const QPointF &origin, qreal,
                            bool sung, QColor base, qreal lit, qint64 pos) {
    const QColor bright = withAlpha(Theme::fg(), 1.0);
    const bool wordFill = sung && !words.empty() && lit > 0.01;
    for (int li = 0; li < lay.lineCount(); ++li) {
        QTextLine tl = lay.lineAt(li);
        if (!wordFill) {
            // Whole line in one color: base, lifting toward white while active.
            QColor c = base;
            if (lit > 0) c = QColor::fromRgbF(base.redF() + (1 - base.redF()) * lit, base.greenF() + (1 - base.greenF()) * lit,
                                              base.blueF() + (1 - base.blueF()) * lit, qMax(base.alphaF(), lit));
            p.setPen(c);
            tl.draw(&p, origin);
            continue;
        }
        // Edge of the sung part within this visual line.
        const int a = tl.textStart(), b = a + tl.textLength();
        qreal edge = tl.naturalTextRect().left() - kFeather;
        for (const Word &w : words) {
            const int from = qMax(w.from, a), to = qMin(w.from + w.len, b);
            if (from >= to) continue;
            const qreal x1 = tl.cursorToX(from), x2 = tl.cursorToX(to);
            if (pos >= w.end || w.end <= w.start) edge = qMax(edge, qMax(x1, x2) + kFeather * 0.5);
            else if (pos > w.start) {
                const qreal f = qreal(pos - w.start) / qreal(w.end - w.start);
                edge = qMax(edge, x1 + (x2 - x1) * f);
            }
        }
        QLinearGradient g(origin.x() + edge - kFeather / 2, 0, origin.x() + edge + kFeather / 2, 0);
        g.setColorAt(0, bright);
        g.setColorAt(1, withAlpha(Theme::fg(), 0.38));
        QPen pen(QBrush{g}, 1);
        p.setPen(pen);
        tl.draw(&p, origin);
    }
}

void LyricsView::paintLine(QPainter &p, Line &l, qreal top, int index) {
    const qreal w = contentWidth();
    const qreal left = leftEdge();
    const qint64 pos = position();
    const qreal lit = l.lit;
    // Idle lines fade with distance from the active ones.
    qreal idle = 0.46;
    if (!m_activeIdx.isEmpty()) {
        const int d = qMin(qAbs(index - m_activeIdx.first()), qAbs(index - m_activeIdx.last()));
        idle = d <= 1 ? 0.5 : (d == 2 ? 0.4 : 0.3);
    }
    if (!m_synced) idle = 0.92;
    const qreal scale = m_synced ? 0.94 + 0.06 * lit : 1.0;
    const QColor base = withAlpha(Theme::fg(), idle);

    p.save();
    const qreal ax = l.alignEnd ? left + w : left;
    p.translate(ax, top + l.h / 2);
    p.scale(scale, scale);
    p.translate(-ax, -(top + l.h / 2));

    if (l.instrumental) {
        // Three pulsing music notes.
        QFont f = font();
        f.setPixelSize(30);
        p.setFont(f);
        for (int i = 0; i < 3; ++i) {
            const qreal ph = 0.5 + 0.5 * qSin(m_time * 3.2 - i * 0.9);
            const qreal a = 0.25 + 0.6 * lit * ph + 0.1 * (1 - lit);
            p.setPen(withAlpha(Theme::fg(), a));
            const qreal x = (l.alignEnd ? left + w - 130 : left) + i * 42;
            p.drawText(QPointF(x, top + 44 - 6 * lit * ph), QStringLiteral("♪"));
        }
        p.restore();
        return;
    }
    qreal y = top;
    if (l.main) {
        drawLayout(p, *l.main, l.words, QPointF(left, y), w, m_synced && !l.words.empty(), base, lit, pos);
        y += l.main->boundingRect().height();
    }
    if (l.bg) {
        y += 4;
        drawLayout(p, *l.bg, l.bgWords, QPointF(left, y), w, m_synced && !l.bgWords.empty(), withAlpha(Theme::fg(), idle * 0.8), lit * 0.85, pos);
        y += l.bg->boundingRect().height();
    }
    if (l.tr) {
        y += 6;
        drawLayout(p, *l.tr, {}, QPointF(left, y), w, false, withAlpha(Theme::fg(), idle * 0.85), lit * 0.8, pos);
        y += l.tr->boundingRect().height();
    }
    if (l.ro) {
        y += 4;
        drawLayout(p, *l.ro, {}, QPointF(left, y), w, false, withAlpha(Theme::fg(), idle * 0.7), lit * 0.7, pos);
    }
    p.restore();
}

void LyricsView::paintEvent(QPaintEvent *) {
    QPainter p(this);
    p.setRenderHints(QPainter::Antialiasing | QPainter::TextAntialiasing | QPainter::SmoothPixmapTransform);
    paintGlow(p);
    if (m_lines.empty()) {
        paintStatus(p);
        return;
    }
    // First visible line by binary search on y.
    const qreal viewTop = m_scroll - 80, viewBottom = m_scroll + height() + 80;
    auto it = std::lower_bound(m_lines.begin(), m_lines.end(), viewTop, [](const Line &l, qreal v) { return l.y + l.h < v; });
    for (; it != m_lines.end() && it->y <= viewBottom; ++it) paintLine(p, *it, it->y - m_scroll, int(it - m_lines.begin()));

    // Fade the top and bottom edges.
    QLinearGradient top(0, 0, 0, 70);
    top.setColorAt(0, QColor(18, 18, 22, 190));
    top.setColorAt(1, QColor(18, 18, 22, 0));
    p.fillRect(QRect(0, 0, width(), 70), top);
    QLinearGradient bot(0, height() - 70, 0, height());
    bot.setColorAt(0, QColor(18, 18, 22, 0));
    bot.setColorAt(1, QColor(18, 18, 22, 190));
    p.fillRect(QRect(0, height() - 70, width(), 70), bot);
}

// ------------------------------------------------------------ interaction

int LyricsView::lineAt(const QPointF &pos) const {
    const qreal y = pos.y() + m_scroll;
    for (size_t i = 0; i < m_lines.size(); ++i)
        if (y >= m_lines[i].y - kLinePad / 2 && y <= m_lines[i].y + m_lines[i].h + kLinePad / 2) return int(i);
    return -1;
}

void LyricsView::mouseMoveEvent(QMouseEvent *e) {
    setCursor(m_synced && lineAt(e->position()) >= 0 ? Qt::PointingHandCursor : Qt::ArrowCursor);
}

void LyricsView::mousePressEvent(QMouseEvent *e) {
    m_pressLine = e->button() == Qt::LeftButton ? lineAt(e->position()) : -1;
    m_pressPos = e->position();
}

void LyricsView::mouseReleaseEvent(QMouseEvent *e) {
    if (m_pressLine >= 0 && m_synced && (e->position() - m_pressPos).manhattanLength() < 6 && lineAt(e->position()) == m_pressLine) {
        m_manual = false;
        emit seekRequested(m_lines[size_t(m_pressLine)].start);
    }
    m_pressLine = -1;
}

void LyricsView::wheelEvent(QWheelEvent *e) {
    const qreal maxScroll = qMax(0.0, m_total - height());
    qreal delta = e->pixelDelta().y() != 0 ? -e->pixelDelta().y() : -e->angleDelta().y() * 0.6;
    m_target = qBound(0.0, (m_manual ? m_target : m_scroll) + delta, maxScroll);
    m_manual = true;
    m_manualClock.restart();
    updateTimer();
    update();
    e->accept();
}
