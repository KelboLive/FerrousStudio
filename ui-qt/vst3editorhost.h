#pragma once

#include <QObject>
#include <QPointer>
#include <QRect>
#include <QSize>
#include <QString>
#include <QTimer>

#include <ferrous_vst3.h>

class QQuickItem;
class QQuickWindow;

// The resolved `ferrous_vst3_editor_*` entry points. Vst3Bridge fills this in
// after QLibrary resolution; the host never links the DLL itself, so a missing
// DLL leaves `open` null and the dock disabled.
struct Vst3EditorApi {
    FerrousVst3Code (*open)(FerrousVst3Plugin *, void *, double, FerrousVst3ResizeFn, void *,
                            FerrousVst3Size *) = nullptr;
    FerrousVst3Code (*close)(FerrousVst3Plugin *) = nullptr;
    FerrousVst3Code (*getSize)(FerrousVst3Plugin *, FerrousVst3Size *) = nullptr;
    int32_t (*canResize)(FerrousVst3Plugin *) = nullptr;
    FerrousVst3Code (*setSize)(FerrousVst3Plugin *, int32_t, int32_t, FerrousVst3Size *) = nullptr;
    FerrousVst3Code (*setDpiScale)(FerrousVst3Plugin *, double) = nullptr;
    int32_t (*isOpen)(FerrousVst3Plugin *) = nullptr;

    bool complete() const
    {
        return open && close && getSize && canResize && setSize && setDpiScale;
    }
};

// Hosts a plugin editor in a plain Win32 child window that this class owns and
// parents to the Qt Quick window containing the QML placeholder.
//
// Why a dedicated HWND instead of the Qt top-level: the plugin's view is a child
// of *our* window, so it survives KDDW reparenting the QML guest into a floating
// window (we call SetParent on our own HWND, the plugin's parent stays valid).
// We also clip it to the placeholder with SetWindowRgn, which a top-level host
// cannot do without clipping the rest of the shell.
//
// Threading: every method (and the plugin resize callback) runs on the GUI
// thread. The resize callback only queues a move/resize, so no window is
// changed while the plugin is inside its own call.
class Vst3EditorHost final : public QObject
{
    Q_OBJECT
    Q_PROPERTY(bool attached READ attached NOTIFY stateChanged)
    Q_PROPERTY(bool open READ isOpen NOTIFY stateChanged)
    Q_PROPERTY(bool covered READ covered WRITE setCovered NOTIFY stateChanged)
    Q_PROPERTY(bool floating READ floating NOTIFY stateChanged)
    Q_PROPERTY(bool resizable READ resizable NOTIFY stateChanged)
    Q_PROPERTY(QString status READ status NOTIFY stateChanged)
    Q_PROPERTY(QString sizeText READ sizeText NOTIFY stateChanged)
    Q_PROPERTY(QString dpiText READ dpiText NOTIFY stateChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY stateChanged)

public:
    explicit Vst3EditorHost(QObject *parent = nullptr);
    ~Vst3EditorHost() override;

    void setApi(const Vst3EditorApi &api) { m_api = api; }
    const Vst3EditorApi &api() const { return m_api; }

    bool attached() const { return m_attached; }
    bool isOpen() const { return m_open; }
    bool covered() const { return m_covered; }
    bool floating() const;
    bool resizable() const { return m_canResize; }
    QString status() const { return m_status; }
    QString sizeText() const { return m_sizeText; }
    QString dpiText() const { return m_dpiText; }
    QString mappingText() const { return m_mappingText; }

    void setShotsDir(const QString &dir) { m_shotsDir = dir; }
    void setCovered(bool covered);

    // windowObject is the ApplicationWindow, dockItem the QML placeholder whose
    // geometry the native editor follows.
    Q_INVOKABLE void attach(QObject *windowObject, QQuickItem *dockItem);

    // Opens `plugin` in the host window. On failure `code` is the ABI code and
    // `error` a GUI-friendly message. The plugin stays owned by Vst3Bridge.
    bool openFor(FerrousVst3Plugin *plugin, int *code, QString *error);

    // Closes the view if open; safe to call repeatedly. Never destroys the
    // plugin: Vst3Bridge calls this before ferrous_vst3_plugin_destroy.
    void closeEditor();

    // Called after the event loop / before the plugin handle goes away.
    void shutdown();

    // PrintWindow captures. captureWindow grabs the enclosing Qt top-level
    // (native children included); captureHost grabs only the editor HWND.
    bool captureWindow(const QString &file);
    bool captureHost(const QString &file);

    // Automation/evidence: re-run the physical-pixel mapping now.
    Q_INVOKABLE void refreshGeometry();

signals:
    void stateChanged();

protected:
    bool eventFilter(QObject *watched, QEvent *event) override;

private:
    void ensureHostWindow(void *parentHwnd);
    void bindWindow(QQuickWindow *window);
    void onDockWindowChanged();
    void updateGeometry();
    void applyEditorSize();
    void applyPluginSize(int width, int height);
    void returnFocusToQt();
    void setStatus(const QString &status);
    void updateTexts(const QRect &pixelRect);
    bool shouldBeVisible() const;
    void* hostHandle() const { return m_host; }

    static void resizeThunk(void *user, int32_t width, int32_t height);

    Vst3EditorApi m_api;
    QPointer<QQuickWindow> m_rootWindow;
    QPointer<QQuickWindow> m_window;
    QPointer<QQuickItem> m_dockItem;

    void *m_host = nullptr;
    void *m_parentHwnd = nullptr;
    FerrousVst3Plugin *m_plugin = nullptr;

    QTimer m_trackTimer;

    QString m_shotsDir;
    QString m_status = QStringLiteral("editor host idle");
    QString m_sizeText;
    QString m_dpiText;
    QString m_mappingText;

    QSize m_editorSize;
    QSize m_lastRequested;
    QSize m_lastApplied;
    QRect m_pixelRect;
    qreal m_dpr = 1.0;
    qreal m_appliedDpr = 0.0;
    int m_appliedClipW = -1;
    int m_appliedClipH = -1;

    bool m_attached = false;
    bool m_open = false;
    bool m_viewReady = false;
    bool m_covered = false;
    bool m_canResize = false;
    bool m_shuttingDown = false;
};
