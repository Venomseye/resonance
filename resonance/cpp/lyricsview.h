// The lyrics page: a drifting colored glow behind smoothly scrolling lines,
// with word-by-word feathered highlighting for word-timed lyrics.
#pragma once
#include <QColor>
#include <QElapsedTimer>
#include <QGlyphRun>
#include <QImage>
#include <QTextLayout>
#include <QTimer>
#include <QWidget>
#include <memory>
#include <vector>

class Backend;

class LyricsView : public QWidget {
    Q_OBJECT
public:
    explicit LyricsView(Backend *b, QWidget *parent = nullptr);

    /// Re-read lyrics from the backend (after a track or offset change).
    void reload();
    /// Playback position in ms from the backend, sampled by the player bar.
    void setPosition(qint64 ms, bool playing);
    /// True while the page is on screen; animation only runs then.
    void setActive(bool on);
    void setDisplay(bool translation, bool romanization);
    /// Reserve space on the left (the cover panel sits there).
    void setInset(int px);

signals:
    void seekRequested(qint64 ms);

protected:
    void paintEvent(QPaintEvent *) override;
    void resizeEvent(QResizeEvent *) override;
    void mousePressEvent(QMouseEvent *) override;
    void mouseReleaseEvent(QMouseEvent *) override;
    void mouseMoveEvent(QMouseEvent *) override;
    void wheelEvent(QWheelEvent *) override;

private:
    /// Glyphs of one word on one visual line, cached at layout time so the
    /// word can be drawn (and popped) on its own without re-shaping text.
    struct Seg {
        int line = 0;           // visual line index in the layout
        QList<QGlyphRun> runs;  // positions relative to the layout origin
        QRectF box;             // union of the runs' bounding rects
    };
    struct Word {
        qint64 start, end;
        int from, len; // UTF-16 offsets into the layout text
        std::vector<Seg> segs;
    };
    struct Line {
        qint64 start = 0, end = 0;
        bool alignEnd = false, instrumental = false;
        QString text, bgText, translation, romanization;
        std::vector<Word> words, bgWords;
        std::unique_ptr<QTextLayout> main, bg, tr, ro;
        qreal y = 0, h = 0;
        QRectF textBox; // ink area of all layouts, relative to (left edge, line top)
        qreal lit = 0;  // 0 = idle, 1 = active (smoothed)
    };

    void layoutLines();
    void layoutOne(Line &l, qreal width);
    static void cacheGlyphs(QTextLayout &lay, std::vector<Word> &words);
    void tick();
    void updateTimer();
    void paintGlow(QPainter &p);
    void paintStatus(QPainter &p);
    void paintLine(QPainter &p, Line &l, qreal top, int index);
    void paintBand(QPainter &p, const Line &l, qreal top);
    void drawLayout(QPainter &p, QTextLayout &lay, const std::vector<Word> &words, const QPointF &origin, bool sung,
                    QColor base, qreal lit, qint64 pos);
    qint64 position() const;
    int lineAt(const QPointF &pos) const;
    qreal anchorY() const { return height() * 0.36; }
    qreal leftEdge() const { return 56 + m_inset; }
    qreal contentWidth() const { return qMax<qreal>(120, width() - leftEdge() - 56); }
    int m_inset = 0;

    Backend *m_b;
    std::vector<Line> m_lines;
    bool m_synced = false;
    QString m_state;
    QString m_status;
    bool m_showTr = true, m_showRo = false;

    // playback
    qint64 m_pos = 0;
    bool m_playing = false;
    QElapsedTimer m_posClock;

    // scrolling
    qreal m_scroll = 0, m_target = 0, m_total = 0;
    QElapsedTimer m_manualClock;
    bool m_manual = false;
    QList<int> m_activeIdx;

    // animation
    QTimer m_timer;
    QElapsedTimer m_frameClock;
    qreal m_time = 0;
    bool m_visible = false;
    QList<QColor> m_glow;
    QImage m_glowImg; // reused every frame
    int m_pressLine = -1;
    QPointF m_pressPos;
};
