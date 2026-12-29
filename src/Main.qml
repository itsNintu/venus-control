import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import "ui"

ApplicationWindow {
    id: app
    // A fixed-size Qt window opens as a floating utility in Hyprland. The
    // regular window keeps the dimensions assigned by the compositor.
    property bool panelMode: false
    readonly property int preferredWidth: Math.max(360, Math.round(374 * theme.scale))
    // Leave room for the bar and compositor gaps. Short displays still
    // scroll, but there is no need to hide the presets on a taller screen.
    readonly property int availableHeight: Math.max(180, Screen.height - Math.max(64, Math.round(52 * theme.scale)))
    readonly property int preferredHeight: Math.min(availableHeight, Math.round(760 * theme.scale))
    readonly property int naturalHeight: controls.implicitHeight
    readonly property int panelHeight: Math.min(availableHeight,
        backend.online ? Math.max(300, naturalHeight) : backend.busy ? preferredHeight : Math.max(180, naturalHeight))
    width: preferredWidth
    height: panelMode ? panelHeight : preferredHeight
    minimumWidth: panelMode ? preferredWidth : 360
    maximumWidth: panelMode ? preferredWidth : 16777215
    minimumHeight: panelMode ? panelHeight : 420
    maximumHeight: panelMode ? panelHeight : 16777215
    visible: true
    title: "Venus Control"
    font.family: "monospace"
    font.pixelSize: theme.font.body
    color: theme.background
    Material.theme: theme.light ? Material.Light : Material.Dark
    Material.accent: theme.accent
    Material.background: theme.background
    Material.foreground: theme.foreground

    // Keep the desktop window a thin host for the same controls as the bar.
    property alias devicePage: controls.devicePage
    property alias grid: controls.grid
    readonly property bool compact: controls.compact
    // Another program may have changed the capture mode meanwhile. A session
    // still on its way reads the modes itself.
    onActiveChanged: if (active && backend.connected && !preview.running) preview.refreshModes()

    QtObject {
        id: strings
        readonly property string language: translator.language
        readonly property string formatLocale: {
            const tag = language
            return Qt.locale().name
        }
        function t(source: string): string {
            const tag = language
            return qsTranslate("Venus", source)
        }
    }
    // The same client and picture as the bar. Only the pipe is this host's.
    Client {
        id: backend
        objectName: "venusSession"
        demoMode: helper.demo
        running: helper.running
        onLaunch: helper.start()
        onWrite: line => helper.write(line)
        onHalt: helper.stop()
        onUnplugged: Qt.quit()
        Component.onCompleted: begin()
    }
    Connections {
        target: helper
        function onLine(text) { backend.receive(text) }
        function onExited() { backend.exited() }
    }
    Preview {
        id: preview
        objectName: "venusPreview"
    }
    CameraPanel {
        id: controls
        objectName: "venusControls"
        anchors.fill: parent
        panelMode: app.panelMode
        onDismiss: app.close()
    }
}
