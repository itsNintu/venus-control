import QtQuick
import QtQuick.Controls.Material
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "ui" as Venus

Panel {
    id: root
    moduleName: "venus.control"
    ipcTarget: "venus.control"
    readonly property bool available: moduleName === "preview" || usb.connected
    visible: available
    readonly property var sessionContent: panel.loadedContent
    implicitWidth: available ? button.implicitWidth : 0
    implicitHeight: available ? button.implicitHeight : 0
    UsbPresence { id: usb; active: root.moduleName !== "preview" }
    onAvailableChanged: if (!available && opened) close()

    onOpenedChanged: {
        if (opened && !available) { close(); return }
        if (opened) panel.ensureContent()?.begin()
        else root.sessionContent?.end()
    }

    BarIconButton {
        id: button
        anchors.fill: parent
        bar: root.bar
        iconComponent: Venus.Glyph {
            name: "webcam"
            implicitWidth: 24
            ink: button.active && button.useActiveColor ? button.activeColor : button.foreground
            // Keep the icon's padding when Omarchy measures the artwork.
            Rectangle { anchors.fill: parent; color: "transparent" }
            // Filter the original pixel grid at fractional display scales.
            layer.enabled: true
            layer.textureSize: Qt.size(width, height)
            layer.smooth: true
        }
        tooltipText: "Venus Control"
        onPressed: mouseButton => {
            if (mouseButton === Qt.LeftButton || mouseButton === Qt.RightButton) root.toggle()
        }
    }

    KeyboardPanel {
        id: panel
        anchorItem: button
        owner: root
        bar: root.bar
        open: root.opened
        focusTarget: panel.loadedContent
        yielding: !!root.sessionContent?.authorizing
        contentWidth: fittedContentWidth(Style.space(374))
        contentHeight: fittedContentHeight(loadedContentHeight)
        padding: Style.space(12)

        content: FocusScope {
            id: surface
            implicitHeight: controls.implicitHeight
            readonly property bool authorizing: backend.authorizing
            function begin() {
                controls.resetPanel()
                backend.begin()
            }
            function end() {
                backend.end()
                controls.resetPanel()
            }

            // Use the shell's current popup palette, type and spacing. No
            // translator or global Qt style is installed in the shell.
            QtObject {
                id: theme
                readonly property var popupColors: Commons.Color.popups
                readonly property var typeSizes: Style.font
                readonly property color foreground: popupColors.text
                readonly property color background: popupColors.background
                readonly property color accent: Commons.Color.accent
                readonly property var colors: ({orange: Commons.Color.warning})
                readonly property int radius: Style.cornerRadius
                readonly property real scale: Style.effectiveSpacingScale
                readonly property var font: ({
                    caption: typeSizes.caption, small: typeSizes.bodySmall, body: typeSizes.body,
                    title: typeSizes.title, display: typeSizes.display, large: typeSizes.displayLarge
                })
            }
            Commons.Translations {
                id: strings
                directory: Qt.resolvedUrl("ui/i18n")
                readonly property string formatLocale: Commons.I18n.formatLocale
            }
            Commons.Translations { id: errors; directory: Qt.resolvedUrl("i18n") }
            Session {
                id: backend
                objectName: "venusSession"
                demoMode: root.moduleName === "preview"
                failureText: errors.t("failed")
                onFrame: url => {
                    if (url && url === preview.source.toString()) ready()
                    else preview.source = url
                }
            }
            // Monitor reparents this image exactly as it does the desktop
            // app's painted preview. Only in-memory JPEG frames are accepted.
            Image {
                id: preview
                objectName: "venusPreview"
                readonly property bool running: !!backend.values.running && backend.requested && !backend.closing
                // Loading the next JPEG must not hide the monitor or resize
                // the card between frames.
                property bool presented: false
                readonly property bool live: running && presented
                readonly property bool configuring: !!backend.values.configuring
                readonly property string error: backend.values.previewError ?? ""
                readonly property var videoModes: backend.values.videoModes ?? {current: {}, modes: [], error: ""}
                function start() { backend.send("start") }
                function stop() { backend.send("stop") }
                function setResolution(id) { backend.send("resolution", id) }
                function refreshModes() { backend.send("modes") }
                onRunningChanged: if (!running) { presented = false; source = "" }
                onStatusChanged: {
                    if (status === Image.Ready) presented = true
                    if (status === Image.Ready || status === Image.Error) backend.ready()
                }
                fillMode: Image.PreserveAspectFit
                cache: false
                asynchronous: true
                retainWhileLoading: true
            }
            Venus.CameraPanel {
                id: controls
                objectName: "venusControls"
                anchors.fill: parent
                focus: true
                panelMode: true
                dropdown: true
                Material.theme: theme.background.hslLightness > 0.5 ? Material.Light : Material.Dark
                Material.accent: theme.accent
                Material.background: theme.background
                Material.foreground: theme.foreground
                onDismiss: root.close()
            }
        }
    }
}
