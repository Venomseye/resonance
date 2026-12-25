// Main window: tabs, search, the four pages and the player bar.
#pragma once
#include <QMainWindow>
#include <QSet>
#include <QTimer>

class Backend;
class PillTabs;
class QStackedWidget;
class QLineEdit;
class QListView;
class QLabel;
class QPushButton;
class IconButton;
class PlayerBar;
class LyricsView;
class LyricsPanel;
class SongsModel;
class AlbumsModel;
class QueueModel;
class SortHeader;
class AlbumView;
class Toast;

/// Centered icon + message (+ optional button) shown when a list is empty.
class EmptyState : public QWidget {
    Q_OBJECT
public:
    EmptyState(const QString &icon, const QString &title, const QString &text, QWidget *parent = nullptr);
    QPushButton *button = nullptr;
    void addButton(const QString &label);
    void setText(const QString &title, const QString &text);

private:
    QLabel *m_title, *m_text;
};

class MainWindow : public QMainWindow {
    Q_OBJECT
public:
    explicit MainWindow(Backend *b, QWidget *parent = nullptr);
    void openPaths(const QStringList &paths);
    void showPage(int page) { m_tabs_setCurrent(page); }
    /// Type into the search field of the current page (developer screenshot hook).
    void typeSearch(const QString &text);

protected:
    void closeEvent(QCloseEvent *) override;
    void keyPressEvent(QKeyEvent *) override;
    void dragEnterEvent(QDragEnterEvent *) override;
    void dropEvent(QDropEvent *) override;
    void resizeEvent(QResizeEvent *) override;

private:
    void m_tabs_setCurrent(int page);
    void buildUi();
    void buildShortcuts();
    void connectBackend();
    void setPage(int page);
    void onTrackChanged();
    void onLibraryChanged();
    void updateEmptyStates();
    void showInfo();
    void showFolders();
    void addFolder();
    void showMenu();
    void songContextMenu(const QPoint &pos);
    void queueContextMenu(const QPoint &pos);
    void albumContextMenu(const QPoint &pos);
    void startEqTimer();

    Backend *m_b;
    PillTabs *m_tabs;
    QStackedWidget *m_pages;
    QLineEdit *m_search;
    QLabel *m_scanLabel;
    IconButton *m_menuButton;
    QWidget *m_searchRow;
    PlayerBar *m_bar;
    Toast *m_toast;

    SongsModel *m_songs;
    AlbumsModel *m_albums;
    QueueModel *m_queue;
    QListView *m_songsView, *m_queueView;
    AlbumView *m_albumsView;
    SortHeader *m_header;
    QStackedWidget *m_songsStack, *m_albumsStack, *m_queueStack;
    EmptyState *m_songsEmpty, *m_albumsEmpty, *m_queueEmpty;
    LyricsPanel *m_lyricsPage;
    QLabel *m_queueCount;
    QLineEdit *m_queueSearch;
    QLabel *m_queueNoResults;
    QStackedWidget *m_queueListStack;
    IconButton *m_queueShuffle;
    QTimer m_eq;
    QTimer m_searchDebounce, m_queueSearchDebounce;
    void updateQueueCount();
    qreal m_eqPhase = 0;
    QString m_accentFor;
};
