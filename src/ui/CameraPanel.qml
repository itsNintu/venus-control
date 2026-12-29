import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Templates as T
import QtQuick.Layouts

// Both hosts provide backend, preview, theme and strings in the QML context.
// All geometry, focus, editors and keyboard actions belong to this one view.
FocusScope {
    id: win
    property bool panelMode: false
    property bool dropdown: false
    signal dismiss()
    implicitHeight: Math.ceil(sections.implicitHeight + 2 * pad
        + (preview.live ? panelWidth * 9 / 16 + smallGap : 0))
    readonly property bool rtl: Qt.locale(strings.language).textDirection === Qt.RightToLeft
    readonly property bool compact: dropdown || width < Math.max(800, 715 * theme.scale) || !backend.online
    readonly property int gap: Math.round((compact ? 10 : 14) * theme.scale)
    readonly property int smallGap: Math.round(8 * theme.scale)
    readonly property int dividerPadding: 4 * smallGap
    readonly property int pad: dropdown ? 0 : Math.max(12, Math.round(10 * theme.scale))
    readonly property int panelWidth: Math.min(width - 2 * pad, Math.round(theme.scale *
            (compact ? 530 : preview.live ? 1500 : 1100)))
    readonly property int leftWidth: compact ? panelWidth : Math.round(panelWidth * (preview.live ? 0.49 : 0.41))
    readonly property color dim: Qt.alpha(theme.foreground, 0.66)
    readonly property color line: Qt.alpha(theme.foreground, 0.12)
    readonly property var c: backend.controls
    readonly property bool shortcuts: !saveDialog.visible && !help.visible && !pickerDialog.visible
    readonly property bool ready: backend.online && !backend.busy
    // Image controls always live together. Only the USB details need a second view.
    property bool devicePage: false
    readonly property bool hasDevice: backend.demo || !!backend.video
    readonly property bool deviceOnly: compact && devicePage
    property int shade: 0
    property bool grid: false
    property int slot: 1
    readonly property var actions: [
        ["Space", strings.t("Start or stop preview")], ["G", strings.t("Toggle grid")],
        ["E", strings.t("Aperture")], ["C", strings.t("White balance")],
        ["F", strings.t("Zoom or crop")], ["R", strings.t("Refresh camera settings")],
        ["Esc", strings.t("Overview")], ["V", strings.t("Resolution")],
        ["D", strings.t("Device & audio")],
        ["Z", strings.t("Set %1").arg(strings.t("Zoom"))], ["I", strings.t("Set %1").arg("ISO")],
        ["Ctrl+Z", strings.t("Undo")], ["Ctrl+Shift+Z", strings.t("Redo")],
        ["1 / 2 / 3", strings.t("Recall a preset")], ["Ctrl+1 / 2 / 3", strings.t("Save a preset")],
        ["?", strings.t("Keyboard shortcuts")], ["Q", strings.t("Quit")]
    ]
    function togglePreview() {
        if (preview.running)
            preview.stop()
        else if (!preview.configuring)
            preview.start()
    }
    function refresh() {
        backend.refresh()
        preview.refreshModes()
        if (devicePage) backend.readDetails()
    }
    function focusDial(dial: DialRow) {
        devicePage = false
        Qt.callLater(() => {
            if (dial === zoomRow && cropPad.visible)
                cropPad.focusMap()
            else
                dial.focusControl()
            win.revealFocus()
        })
    }
    function askSave(n: int) {
        if (!ready)
            return
        slot = n
        nameField.text = backend.presets[n - 1] || strings.t("Preset %1").arg(n)
        saveDialog.open()
    }
    Connections {
        target: backend
        function onCameraChanged() {
            saveDialog.close()
            pickerDialog.close()
            win.shade = 0
            win.devicePage = false
        }
    }
    function resetPanel() {
        saveDialog.close()
        pickerDialog.close()
        help.close()
        devicePage = false
        shade = 0
        settingsScroll.contentY = 0
    }
    Shortcut {
        sequence: "Escape"
        enabled: win.shortcuts && (win.dropdown || win.devicePage)
        onActivated: win.devicePage ? win.devicePage = false : win.dismiss()
    }
    Shortcut { sequence: "Space"; enabled: win.shortcuts; onActivated: win.togglePreview() }
    Shortcut { sequence: "Q"; enabled: win.shortcuts; onActivated: win.dismiss() }
    Shortcut { sequence: "?"; enabled: !saveDialog.visible && !pickerDialog.visible; onActivated: help.visible ? help.close() : help.open() }
    Shortcut { sequence: "G"; enabled: win.shortcuts; onActivated: win.grid = !win.grid }
    Shortcut { sequence: "R"; enabled: win.shortcuts && !backend.busy; onActivated: win.refresh() }
    Shortcut {
        sequence: "V"
        enabled: win.shortcuts && resolution.available
        onActivated: {
            if (win.deviceOnly)
                win.devicePage = false
            Qt.callLater(() => resolution.edit(win.dropdown ? modeButtons : resolutionReading))
        }
    }
    Shortcut { sequence: "E"; enabled: win.shortcuts && backend.online; onActivated: win.focusDial(expRow) }
    Shortcut { sequence: "C"; enabled: win.shortcuts && backend.online; onActivated: win.focusDial(whiteBalance) }
    Shortcut { sequence: "F"; enabled: win.shortcuts && backend.online; onActivated: win.focusDial(zoomRow) }
    Shortcut { sequence: "D"; enabled: win.shortcuts && win.hasDevice; onActivated: win.devicePage = !win.devicePage }
    Shortcut { sequence: "Z"; enabled: win.shortcuts && win.ready; onActivated: zoomRow.edit() }
    Shortcut {
        sequence: "I"
        enabled: win.shortcuts && win.ready
        onActivated: {
            win.devicePage = false
            Qt.callLater(() => isoRow.edit())
        }
    }
    Shortcut { sequence: "Ctrl+Z"; enabled: win.shortcuts && backend.canUndo; onActivated: backend.undo() }
    Shortcut { sequence: "Ctrl+Shift+Z"; enabled: win.shortcuts && backend.canRedo; onActivated: backend.redo() }
    Shortcut { sequence: "1"; enabled: win.shortcuts && win.ready; onActivated: backend.recall(1) }
    Shortcut { sequence: "2"; enabled: win.shortcuts && win.ready; onActivated: backend.recall(2) }
    Shortcut { sequence: "3"; enabled: win.shortcuts && win.ready; onActivated: backend.recall(3) }
    Shortcut { sequence: "Ctrl+1"; enabled: win.shortcuts; onActivated: win.askSave(1) }
    Shortcut { sequence: "Ctrl+2"; enabled: win.shortcuts; onActivated: win.askSave(2) }
    Shortcut { sequence: "Ctrl+3"; enabled: win.shortcuts; onActivated: win.askSave(3) }

    ValuePicker {
        id: pickerDialog
        parent: win
        rtl: win.rtl
        dim: !win.dropdown
    }
    QtObject {
        id: resolution
        readonly property string key: "resolution"
        readonly property string idBase: key
        readonly property string title: strings.t("Resolution")
        readonly property var steps: preview.videoModes.modes
        readonly property int current: steps.findIndex(mode => mode.id === preview.videoModes.current.id)
        readonly property var formats: steps[current]?.formats ?? []
        readonly property string pixelFormat: preview.videoModes.current.format ?? ""
        function formatName(name: string): string { return name === "MJPG" ? "MJPEG" : name }
        readonly property int minimum: 0
        readonly property int maximum: steps.length - 1
        readonly property int decimals: 0
        readonly property bool hasValue: steps.length > 0 && !!preview.videoModes.current.id
        readonly property bool available: hasValue && !preview.configuring && (win.dropdown || !backend.busy)
        function shortLabel(index: int): string {
            return parts(index).join(" ")
        }
        function format(index: int): string {
            const pair = parts(index)
            return pair.length ? strings.t("%1 · %2 fps").arg(pair[0]).arg(pair[1]) : ""
        }
        function parts(index: int): list<string> {
            const lang = strings.language
            const mode = steps[index] || preview.videoModes.current
            if (!mode.id)
                return []
            let locale = Qt.locale(strings.formatLocale)
            locale.numberOptions = Locale.OmitGroupSeparator
            const size = mode.height === 2160 && mode.width === 3840 ? "4K" :
                         mode.height.toLocaleString(locale, "f", 0) + "p"
            const rate = mode.fps.toLocaleString(locale, "f", Number.isInteger(mode.fps) ? 0 : 2)
            return [size, rate]
        }
        function edit(anchor: Item) { pickerDialog.edit(resolution, anchor) }
        function commit(index: int) {
            if (available && steps[index])
                preview.setResolution(steps[index].id)
        }
    }
    component ControlRow: DialRow { picker: pickerDialog }
    component ImageDial: ControlRow { paired: true }
    component Caption: Text {
        font.family: "monospace"
        font.pixelSize: theme.font.caption
        topPadding: Math.ceil(font.pixelSize * 0.15)
        font.bold: true
        font.capitalization: Font.AllUppercase
        color: Qt.alpha(theme.foreground, 0.7)
        textFormat: Text.PlainText
    }
    component Note: Text {
        Layout.fillWidth: true
        color: win.dim
        font.family: "monospace"
        font.pixelSize: theme.font.small
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
    }
    component Divider: Rectangle {
        // The adjoining layouts already supply part of the padding. A
        // divider at a section boundary can have different layouts on either side.
        property real spacingAbove: win.smallGap
        property real spacingBelow: win.smallGap
        Layout.fillWidth: true
        Layout.topMargin: Math.max(0, win.dividerPadding - spacingAbove)
        Layout.bottomMargin: Math.max(0, win.dividerPadding - spacingBelow)
        implicitHeight: 1
        color: win.line
    }
    component Toggle: AbstractButton {
        id: toggle
        required property string title
        required property bool active
        property string hint: ""
        property bool local: false
        signal flip()
        Layout.fillWidth: true
        implicitHeight: Math.max(24, Math.round(21 * theme.scale), contentItem.implicitHeight)
        hoverEnabled: true
        ToolTip.visible: hovered && hint !== ""
        ToolTip.delay: 550
        ToolTip.text: hint
        Accessible.name: title
        Accessible.role: Accessible.CheckBox
        Accessible.checkable: true
        Accessible.checked: active
        HoverHandler { cursorShape: Qt.PointingHandCursor }
        onClicked: if (local || win.ready) flip()
        contentItem: RowLayout {
            spacing: win.smallGap
            Note {
                text: toggle.title
                color: toggle.hovered || toggle.visualFocus ? theme.foreground : win.dim
            }
            Rectangle {
                implicitHeight: Math.round(14 * theme.scale)
                implicitWidth: Math.round(implicitHeight * 1.9)
                radius: theme.radius > 0 ? height / 2 : 0
                color: Qt.alpha(theme.foreground, toggle.active ? 0.18 : toggle.hovered ? 0.08 : 0.04)
                border.color: toggle.visualFocus ? theme.foreground : Qt.alpha(theme.foreground, 0.4)
                border.width: toggle.visualFocus || toggle.hovered || !toggle.active ? 1 : 0
                Rectangle {
                    readonly property int inset: Math.max(2, Math.round(parent.height * 0.14))
                    anchors.verticalCenter: parent.verticalCenter
                    x: toggle.active !== toggle.mirrored ? parent.width - width - inset : inset
                    width: parent.height - 2 * inset
                    height: width
                    radius: parent.radius
                    color: Qt.alpha(theme.foreground, toggle.active ? 1 : 0.8)
                }
            }
        }
    }
    component Entry: AbstractButton {
        id: reading
        required property string label
        property string value: ""
        property string arrow: ""
        property string hint: ""
        Layout.fillWidth: true
        Layout.preferredWidth: 1
        implicitHeight: Math.max(24, Math.round(21 * theme.scale))
        hoverEnabled: true
        Accessible.name: value ? label + " · " + value : label
        HoverHandler { cursorShape: Qt.PointingHandCursor }
        ToolTip.visible: hovered && !!hint
        ToolTip.delay: 550
        ToolTip.text: hint
        background: Rectangle {
            color: Qt.alpha(theme.foreground, reading.hovered ? 0.08 : 0)
            border.color: reading.visualFocus ? theme.foreground : "transparent"
            radius: Math.min(4, theme.radius)
        }
        contentItem: RowLayout {
            spacing: win.smallGap
            Note {
                horizontalAlignment: Text.AlignLeft
                text: reading.label
                elide: Text.ElideRight
                wrapMode: Text.NoWrap
                color: reading.hovered ? theme.foreground : win.dim
            }
            Text {
                text: reading.value
                color: theme.foreground
                font.family: "monospace"
                font.pixelSize: theme.font.small
                textFormat: Text.PlainText
            }
            Glyph { name: reading.arrow; ink: win.dim; implicitWidth: theme.font.small }
        }
    }
    component Reading: Entry {
        id: summary
        required property var dial
        label: dial.title
        value: dial.format(dial.current)
        objectName: dial.idBase + "Summary"
        visible: dial.hasValue
        enabled: dial.available
        onClicked: dial.edit(summary)
        hint: strings.t("Set %1").arg(dial.title)
    }
    component ExposureLock: Toggle {
        objectName: "lockToggle"
        title: strings.t("Exposure lock")
        visible: !!win.c.lock
        enabled: win.c.lock?.enable === 1
        active: win.c.lock?.cur === 1
        onFlip: backend.setValue("lock", active ? 0 : 1)
    }
    component FaceTracking: Toggle {
        objectName: "faceToggle"
        title: strings.t("Face tracking autofocus")
        hint: !win.c.spot ? "" : active ? strings.t("Turn off face tracking to place the focus point.")
                                       : strings.t("Click the live preview to move the focus point.")
        visible: !!win.c.face
        active: win.c.face?.cur === 1
        onFlip: backend.setValue("face", active ? 0 : 1)
    }
    component Surface: Rectangle {
        radius: theme.radius
        color: theme.background
        border.color: Qt.alpha(theme.foreground, 0.4)
    }
    // Keep the scrollbar in the gutter, away from the ends of the sliders.
    component Rail: ScrollBar {
        required property Flickable owner
        parent: owner.parent
        anchors.left: owner.right
        anchors.leftMargin: 2
        anchors.top: owner.top
        anchors.bottom: owner.bottom
        width: 9
        visible: owner.visible && size < 1
        policy: ScrollBar.AsNeeded
    }
    component Tool: PanelButton {
        plain: true
        symbolSize: Math.round(theme.font.body * 1.32)
        implicitHeight: Math.max(29, Math.round(26 * theme.scale))
        implicitWidth: implicitHeight
        ink: Qt.alpha(theme.foreground, hovered || visualFocus ? 1 : 0.86)
    }

    onDevicePageChanged: {
        settingsScroll.contentY = 0
        if (devicePage) backend.readDetails()
        else {
            devicePane.expanded = false
            devicePane.screenHelp = false
            devicePane.guideError = false
        }
    }

    // Qt's overlay spans an entire screen inside a layer-shell panel.
    // Keep the editors and their shade inside the actual camera card.
    Rectangle {
        anchors.fill: parent
        z: 100
        visible: win.dropdown && !win.shortcuts
        color: pickerDialog.visible ? "#49000000" : "#a0000000"
    }
    readonly property Item activeFocusItem: Window.activeFocusItem
    // Tabbing to a control below a short viewport also brings it into view.
    function revealFocus() {
        const focus = win.activeFocusItem
        if (!focus || !win.shortcuts)
            return
        for (let node = focus.parent; node; node = node.parent) {
            const area = node === settingsScroll.contentItem ? settingsScroll :
                         node === wideQuick.contentItem ? wideQuick : null
            if (!area)
                continue
            const y = focus.mapToItem(node, 0, 0).y
            if (y < area.contentY)
                area.contentY = Math.max(0, y - win.smallGap)
            else if (y + focus.height > area.contentY + area.height)
                area.contentY = Math.min(Math.max(0, area.contentHeight - area.height), y + focus.height + win.smallGap - area.height)
            break
        }
    }
    // Check the common base of all styled controls once focus has settled.
    function revealKeyboardFocus() {
        const control = activeFocusItem as T.Control
        if (control?.visualFocus)
            revealFocus()
    }
    onActiveFocusItemChanged: Qt.callLater(revealKeyboardFocus)
    onWidthChanged: if (pickerDialog.visible) Qt.callLater(pickerDialog.reposition)
    onHeightChanged: if (pickerDialog.visible) Qt.callLater(pickerDialog.reposition)

    Item {
        anchors.centerIn: parent
        width: win.panelWidth
        height: Math.ceil(Math.min(parent.height - 2 * win.pad,
                        preview.live ? parent.height : Math.max(win.compact ? 0 : quick.implicitHeight,
                                                              sections.implicitHeight)))
        LayoutMirroring.enabled: win.rtl
        LayoutMirroring.childrenInherit: true
        Item {
            id: desk
            anchors.top: parent.top
            anchors.left: parent.left
            width: win.leftWidth
            height: win.compact ? (monitor.visible ? monitor.height + win.smallGap : 0) : parent.height
            Monitor {
                id: monitor
                objectName: "monitor"
                anchors.horizontalCenter: parent.horizontalCenter
                focusEnabled: !win.devicePage
                grid: win.grid
                width: Math.min(desk.width, Math.floor((win.compact ? desk.parent.height * 0.35
                                    : Math.max(115, desk.height - quick.implicitHeight - win.gap)) * 16 / 9))
            }
            Flickable {
                id: wideQuick
                visible: !win.compact
                anchors.top: parent.top
                anchors.topMargin: monitor.visible ? monitor.height + win.gap : 0
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                contentWidth: width
                contentHeight: quick.implicitHeight
                ScrollBar.vertical: Rail { owner: wideQuick }
            }
        }
        ColumnLayout {
            id: quick
            parent: win.compact ? stackedQuick : wideQuick.contentItem
            width: parent.width
            spacing: win.smallGap
            ControlRow {
                id: zoomRow
                hero: true
                inBar: win.dropdown
                statusText: win.dropdown && resolution.hasValue && !backend.demo
                            ? resolution.format(resolution.current) : ""
                key: "zoom"
                title: strings.t("Zoom")
                suffix: "×"
                decimals: 1
            }
            CropPad {
                id: cropPad
                Layout.fillWidth: true
                // While the video is pinned, keep the map about as tall as
                // the directional pad to leave room for the presets.
                Layout.maximumWidth: win.compact && preview.live ? 340 : Infinity
                Layout.alignment: Qt.AlignHCenter
                visible: !win.deviceOnly && zoomed
                crop: win.c.crop || ({})
            }
            RowLayout {
                objectName: "cameraHeader"
                Layout.fillWidth: true
                Layout.topMargin: backend.online && !win.deviceOnly ? win.dividerPadding - quick.spacing : 0
                spacing: 2
                Caption { text: strings.t("Camera"); visible: !win.deviceOnly }
                PanelButton {
                    objectName: "backButton"
                    visible: win.deviceOnly
                    symbol: win.rtl ? "chevron-right" : "chevron-left"
                    text: strings.t("Overview")
                    hint: "Esc"
                    plain: true
                    implicitHeight: Math.max(29, Math.round(26 * theme.scale))
                    implicitWidth: contentItem.implicitWidth + 10
                    onClicked: win.devicePage = false
                }
                Item { Layout.fillWidth: true }
                Tool {
                    objectName: "centerFocus"
                    visible: !win.devicePage && win.c.spot?.enable === 1 && win.c.face?.cur !== 1
                    symbol: "target"
                    hint: strings.t("Center focus")
                    onClicked: if (win.ready) backend.place("spot", 0.5, 0.5)
                }
                Tool {
                    objectName: preview.running ? "stopPreview" : "startPreview"
                    visible: win.deviceOnly && (backend.demo || !!backend.video)
                    hint: (preview.running ? strings.t("Stop preview") : strings.t("Start preview")) + "  ·  Space"
                    symbol: preview.running ? "stop" : "video"
                    selected: preview.running
                    ink: theme.foreground
                    onClicked: win.togglePreview()
                }
                Tool {
                    objectName: "gridToggle"
                    visible: preview.live
                    symbol: "grid-3x3"
                    hint: strings.t("Toggle grid") + "  ·  G"
                    selected: win.grid
                    onClicked: win.grid = !win.grid
                }
            }
            ColumnLayout {
                visible: !win.deviceOnly && (backend.online || win.hasDevice)
                Layout.fillWidth: true
                spacing: 0
                Reading { id: resolutionReading; visible: !win.dropdown && resolution.hasValue; dial: resolution }
                RowLayout {
                    id: modeButtons
                    objectName: "modeButtons"
                    Layout.fillWidth: true
                    Layout.bottomMargin: win.smallGap
                    visible: win.dropdown && resolution.hasValue
                    spacing: Math.round(6 * theme.scale)
                    Repeater {
                        model: win.dropdown ? resolution.steps : []
                        PanelButton {
                            required property int index
                            Layout.fillWidth: true
                            Layout.preferredWidth: 1
                            implicitWidth: 1
                            objectName: "mode" + index
                            implicitHeight: Math.round(30 * theme.scale)
                            typeSize: theme.font.small
                            text: resolution.shortLabel(index)
                            hint: resolution.title + "  ·  " + resolution.format(index)
                            selected: resolution.current === index
                            Accessible.selected: selected
                            Accessible.name: hint
                            enabled: !preview.configuring
                            onClicked: resolution.commit(index)
                        }
                    }
                }
                Toggle {
                    objectName: "previewToggle"
                    local: true
                    title: strings.t("Live preview")
                    hint: strings.t("Leave preview off while another app uses the camera.") + "  ·  Space"
                    visible: backend.demo || !!backend.video
                    active: preview.running
                    onFlip: win.togglePreview()
                }
                FaceTracking {}
                Entry {
                    objectName: "deviceButton"
                    label: strings.t("Device & audio")
                    value: resolution.formatName(resolution.pixelFormat)
                    arrow: win.devicePage ? "chevron-down" : win.rtl ? "chevron-left" : "chevron-right"
                    hint: "D"
                    onClicked: win.devicePage = !win.devicePage
                }
            }
            Note {
                visible: text !== ""
                text: preview.error || backend.error || preview.videoModes.error ||
                      (!backend.online && backend.busy ? strings.t("Reading settings…") : "")
                color: backend.online ? theme.colors.orange : win.dim
            }
            PanelButton {
                visible: backend.needsAccess
                text: strings.t("Allow until unplugged")
                primary: true
                onClicked: backend.requestAccess()
            }
            Item {
                id: widePresets
                visible: !win.compact
                Layout.fillWidth: true
                implicitHeight: presets.implicitHeight
            }
        }
        Rectangle {
            visible: !win.compact
            anchors.left: desk.right
            anchors.leftMargin: win.gap
            width: 1
            height: Math.min(parent.height, Math.max(sections.implicitHeight, quick.implicitHeight +
                       (monitor.visible ? monitor.height + win.gap : 0)))
            color: win.line
        }
        Flickable {
            id: settingsScroll
            objectName: "settingsScroll"
            // At fractional scales Qt can round the clip inward by a pixel.
            // Let it extend into the shell padding without moving the controls.
            readonly property int clipMargin: win.dropdown ? 2 : 0
            anchors.left: parent.left
            anchors.leftMargin: (win.compact ? 0 : desk.width + 2 * win.gap) - clipMargin
            anchors.right: parent.right
            anchors.rightMargin: -clipMargin
            anchors.top: parent.top
            anchors.topMargin: win.compact ? desk.height : 0
            anchors.bottom: parent.bottom
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            contentWidth: width
            contentHeight: sections.implicitHeight
            ScrollBar.vertical: Rail {
                owner: settingsScroll
                anchors.leftMargin: 2 - settingsScroll.clipMargin
            }
            ColumnLayout {
                id: sections
                x: settingsScroll.clipMargin
                width: settingsScroll.width - 2 * settingsScroll.clipMargin
                spacing: win.gap
                Item {
                    id: stackedQuick
                    visible: win.compact
                    Layout.fillWidth: true
                    implicitHeight: quick.implicitHeight
                }
                ColumnLayout {
                    id: inspector
                    objectName: "inspector"
                    visible: backend.online && !win.devicePage
                    Layout.fillWidth: true
                    spacing: win.smallGap
                    Divider {
                        objectName: "imageDivider"
                        visible: win.compact
                        spacingAbove: sections.spacing
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        Caption { text: strings.t("Image") }
                        Item { Layout.fillWidth: true }
                        ExposureLock { Layout.fillWidth: false }
                    }
                    GridLayout {
                        id: imageDials
                        objectName: "imageDials"
                        Layout.fillWidth: true
                        columns: width >= theme.font.small * 24 ? 2 : 1
                        uniformCellWidths: true
                        columnSpacing: Math.round(20 * theme.scale)
                        rowSpacing: Math.round(2 * theme.scale)
                        ImageDial { id: expRow; key: "aperture"; title: strings.t("Aperture"); prefix: "ƒ/" }
                        ImageDial {
                            id: whiteBalance
                            key: "wb"
                            title: strings.t("White balance")
                            shortTitle: width < 14 * theme.font.small ? strings.t("WB") : strings.t("White bal.")
                            suffix: " K"
                        }
                        ImageDial { key: "shutter"; title: strings.t("Shutter speed"); shortTitle: strings.t("Shutter"); suffix: " s" }
                        ImageDial { key: "contrast"; title: strings.t("Contrast") }
                        ImageDial { id: isoRow; key: "iso"; title: "ISO" }
                        ImageDial { key: "saturation"; title: strings.t("Saturation") }
                        ImageDial {
                            key: "ev"
                            title: strings.t("Exposure compensation")
                            shortTitle: strings.t("Exposure")
                            decimals: 2
                            suffix: " EV"
                            unavailableHint: strings.t("Set ISO or shutter speed to Auto to adjust exposure compensation.")
                        }
                        ImageDial { key: "sharpness"; title: strings.t("Sharpness") }
                    }
                    RowLayout {
                        visible: !!win.c.flicker
                        Layout.fillWidth: true
                        spacing: 4
                        Label {
                            font.family: "monospace"
                            textFormat: Text.PlainText
                            Layout.fillWidth: true
                            Layout.preferredWidth: 1.75
                            wrapMode: Text.Wrap
                            text: strings.t("Anti-flicker")
                            font.pixelSize: theme.font.small
                            color: win.dim
                        }
                        Repeater {
                            model: win.c.flicker?.list ?? []
                            PanelButton {
                                required property int index
                                required property string modelData
                                Layout.fillWidth: true
                                Layout.preferredWidth: 1
                                implicitWidth: 60
                                implicitHeight: Math.round(26 * theme.scale)
                                typeSize: theme.font.small
                                enabled: win.c.flicker?.enable === 1
                                text: modelData === "OFF" ? strings.t("Off") : modelData.replace("HZ", " Hz")
                                selected: index === win.c.flicker?.cur
                                onClicked: if (win.ready) backend.setValue("flicker", index)
                            }
                        }
                    }
                    Toggle {
                        objectName: "mixerToggle"
                        visible: !!win.c.tone
                        title: strings.t("Color mixer")
                        active: !!win.c.tone?.open
                        onFlip: backend.setTone(0, "open", active ? 0 : 1)
                    }
                    RowLayout {
                        visible: !!win.c.tone?.open
                        Layout.fillWidth: true
                        spacing: 2
                        Repeater {
                            model: win.c.tone?.list ?? []
                            RadioButton {
                                id: swatch
                                required property int index
                                required property var modelData
                                Layout.fillWidth: true
                                implicitWidth: 28
                                implicitHeight: 32
                                checked: win.shade === index
                                Accessible.name: strings.t("Color %1").arg(index + 1)
                                indicator: Rectangle {
                                    anchors.centerIn: parent
                                    width: 26; height: 26; radius: 13
                                    color: "#" + Number(swatch.modelData.color).toString(16).slice(-6)
                                    border.color: theme.foreground
                                    border.width: swatch.checked || swatch.visualFocus ? 3 : 0
                                }
                                onClicked: win.shade = index
                            }
                        }
                    }
                    Repeater {
                        model: [strings.t("Hue"), strings.t("Color saturation"), strings.t("Lightness")]
                        ControlRow {
                            required property int index
                            required property string modelData
                            key: ["phase", "saturation", "value"][index]
                            idBase: "tone-" + key
                            title: modelData
                            custom: true
                            available: win.c.tone?.enable === 1
                            minimum: -100; maximum: 100
                            current: win.c.tone?.list[win.shade]?.[key] ?? 0
                            defaultValue: win.c.tone?.list[win.shade]?.[key + "Default"]
                            visible: !!win.c.tone?.open
                            onEdited: number => backend.setTone(win.shade, key, number)
                        }
                    }
                }
                ColumnLayout {
                    id: devicePane
                    objectName: "devicePane"
                    visible: win.devicePage
                    Layout.fillWidth: true
                    spacing: win.smallGap
                    property bool expanded: false
                    property bool screenHelp: false
                    property bool guideError: false
                    readonly property url guide: "https://faq.hollyland.com/firmware-updates/cameras/venusliv-air"
                    readonly property var info: backend.details
                    readonly property var update: backend.firmwareUpdate
                    readonly property var mic: info.microphone ?? ({})
                    readonly property var unavailable: info.unavailable ?? []
                    Caption { text: strings.t("USB video format"); visible: resolution.hasValue }
                    Reading { objectName: "deviceResolution"; dial: resolution }
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Math.round(6 * theme.scale)
                        visible: resolution.formats.length > 0
                        Repeater {
                            model: resolution.formats
                            PanelButton {
                                required property string modelData
                                objectName: "format" + modelData
                                text: resolution.formatName(modelData)
                                selected: resolution.pixelFormat === modelData
                                Accessible.selected: selected
                                enabled: !preview.configuring
                                Layout.fillWidth: true
                                Layout.preferredWidth: 1
                                implicitHeight: Math.round(30 * theme.scale)
                                onClicked: preview.setResolution(modelData)
                            }
                        }
                    }
                    Divider { objectName: "microphoneDivider"; visible: resolution.hasValue }
                    Caption { text: strings.t("USB microphone") }
                    Note {
                        visible: text !== ""
                        text: devicePane.mic.error || (devicePane.mic.level === undefined ? strings.t("Reading settings…") : "")
                    }
                    ControlRow {
                        key: "mic"
                        title: strings.t("Microphone level")
                        custom: true
                        suffix: "%"
                        visible: devicePane.mic.level !== undefined
                        current: devicePane.mic.level ?? 0
                        available: !!devicePane.mic.levelWritable && !backend.readingDetails
                        minimum: 0
                        maximum: 100
                        onEdited: number => backend.setMicrophone("level", Math.round(number))
                    }
                    Toggle {
                        objectName: "muteToggle"
                        title: strings.t("Mute microphone")
                        visible: devicePane.mic.mute !== undefined
                        local: true
                        active: !!devicePane.mic.mute
                        enabled: !!devicePane.mic.muteWritable && !backend.readingDetails
                        onFlip: backend.setMicrophone("mute", active ? 0 : 1)
                    }
                    Divider { objectName: "deviceDivider" }
                    Caption { text: strings.t("Device") }
                    Note {
                        text: devicePane.info.error || ""
                        visible: !!text && text !== backend.error
                        color: theme.colors.orange
                    }
                    DeviceLine {
                        objectName: "firmwareInstalled"
                        label: strings.t("Firmware")
                        value: devicePane.info.firmware ?? (backend.readingDetails ? "…" : strings.t("Unknown"))
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Math.round(6 * theme.scale)
                        PanelButton {
                            objectName: "firmwareCheck"
                            Layout.fillWidth: true
                            Layout.preferredWidth: 1
                            implicitHeight: Math.round(30 * theme.scale)
                            text: devicePane.update.status === "checking" ? strings.t("Checking…") : strings.t("Check for updates")
                            enabled: !backend.readingDetails && devicePane.update.status !== "checking"
                            onClicked: backend.checkFirmware()
                        }
                        PanelButton {
                            objectName: "firmwareGuide"
                            Layout.fillWidth: true
                            Layout.preferredWidth: 1
                            implicitHeight: Math.round(30 * theme.scale)
                            symbol: "external-link"
                            text: strings.t("Hollyland guide")
                            hint: devicePane.guide.toString()
                            onClicked: devicePane.guideError = !Qt.openUrlExternally(devicePane.guide)
                        }
                    }
                    Note {
                        visible: devicePane.guideError
                        text: devicePane.guide.toString()
                        wrapMode: Text.WrapAnywhere
                    }
                    Note {
                        id: firmwareStatus
                        objectName: "firmwareStatus"
                        visible: text !== ""
                        color: theme.foreground
                        text: {
                            const update = devicePane.update
                            switch (update.status) {
                            case "newer": return strings.t("New firmware listed · %1").arg(update.latest)
                            case "matches": return strings.t("Your version matches Hollyland’s listing.")
                            case "ahead": return strings.t("Your version is newer than the listed %1.").arg(update.latest)
                            case "listed": return strings.t("Latest listed firmware · %1").arg(update.latest)
                            case "unlisted": return strings.t("Hollyland lists no firmware version for the Air.")
                            case "offline": return strings.t("Couldn’t reach Hollyland. Try again later.")
                            case "invalid": return strings.t("Couldn’t verify Hollyland’s firmware listing.")
                            default: return ""
                            }
                        }
                    }
                    Note {
                        objectName: "firmwareSteps"
                        visible: firmwareStatus.visible
                        text: strings.t("Connect the camera to the internet. Swipe down and open Settings → Version → Check for Updates.")
                    }
                    DeviceLine {
                        label: strings.t("USB link")
                        value: devicePane.info.mbps ? strings.t("%1 Mb/s").arg(devicePane.info.mbps) : ""
                    }
                    DeviceLine {
                        label: strings.t("Color profiles")
                        value: (devicePane.info.profiles ?? []).join(" · ")
                    }
                    Entry {
                        objectName: "screenHelp"
                        label: strings.t("Display brightness")
                        value: strings.t("On camera")
                        arrow: devicePane.screenHelp ? "chevron-down" : win.rtl ? "chevron-left" : "chevron-right"
                        onClicked: devicePane.screenHelp = !devicePane.screenHelp
                    }
                    Note {
                        visible: devicePane.screenHelp
                        text: strings.t("Swipe down on the camera and tap Display Brightness. No USB screen-off control was detected.")
                    }
                    Entry {
                        objectName: "unavailableButton"
                        visible: devicePane.unavailable.length > 0
                        label: strings.t("Unavailable on this camera")
                        value: String(devicePane.unavailable.length)
                        arrow: devicePane.expanded ? "chevron-down" : win.rtl ? "chevron-left" : "chevron-right"
                        onClicked: devicePane.expanded = !devicePane.expanded
                    }
                    Note {
                        objectName: "unavailableList"
                        visible: devicePane.expanded && devicePane.unavailable.length > 0
                        text: devicePane.unavailable.join(" · ")
                    }
                }
                Item {
                    id: stackedPresets
                    visible: win.compact && backend.online && !win.devicePage
                    Layout.fillWidth: true
                    implicitHeight: presets.implicitHeight
                }
            }
        }
        ColumnLayout {
            id: presets
            parent: win.compact ? stackedPresets : widePresets
            width: parent.width
            spacing: win.gap
            Divider {
                objectName: "presetsDivider"
                spacingAbove: win.compact ? sections.spacing : quick.spacing
                spacingBelow: presets.spacing
            }
            Caption { text: strings.t("Local presets") }
            PresetBar { Layout.fillWidth: true; onSave: slot => win.askSave(slot) }
        }
    }

    component DeviceLine: RowLayout {
        required property string label
        required property string value
        Layout.fillWidth: true
        spacing: win.smallGap
        visible: value !== ""
        Note { text: parent.label; Layout.preferredWidth: 1 }
        Note {
            text: parent.value
            color: theme.foreground
            horizontalAlignment: Text.AlignRight
            Layout.preferredWidth: 1
        }
    }

    Popup {
        id: help
        width: Math.min(win.width - 24, 465)
        height: Math.min(win.height - 24, commands.implicitHeight + padding * 2)
        objectName: "help"
        parent: win
        anchors.centerIn: parent
        dim: !win.dropdown
        modal: true
        Overlay.modal: Rectangle { color: "#a0000000" }
        focus: true
        padding: win.gap
        background: Surface {}
        onOpened: helpScroll.contentY = 0
        contentItem: Flickable {
            id: helpScroll
            objectName: "helpScroll"
            clip: true
            contentHeight: commands.implicitHeight
            contentWidth: width
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: Rail { owner: helpScroll }
            Keys.onDownPressed: contentY = Math.min(Math.max(0, contentHeight - height), contentY + 32)
            Keys.onUpPressed: contentY = Math.max(0, contentY - 32)
            focus: true
            ColumnLayout {
                id: commands
                width: helpScroll.width
                spacing: win.height < 560 ? 5 : 9
                LayoutMirroring.enabled: win.rtl
                LayoutMirroring.childrenInherit: true
                RowLayout {
                    Layout.fillWidth: true
                    Glyph { name: "keyboard"; implicitWidth: theme.font.title + 3 }
                    Label {
                        color: theme.foreground
                        font.family: "monospace"
                        textFormat: Text.PlainText
                        Layout.fillWidth: true
                        Layout.leftMargin: 5
                        text: strings.t("Keyboard shortcuts")
                        font.pixelSize: theme.font.title
                        font.bold: true
                        wrapMode: Text.Wrap
                    }
                    Tool { symbol: "close"; hint: strings.t("Close"); onClicked: help.close() }
                }
                Divider {
                    objectName: "shortcutsDivider"
                    spacingAbove: commands.spacing
                    spacingBelow: commands.spacing
                }
                Repeater {
                    model: win.actions
                    RowLayout {
                        id: shortcut
                        required property var modelData
                        spacing: win.smallGap
                        Note { text: shortcut.modelData[1]; color: win.dim }
                        Text {
                            text: shortcut.modelData[0]
                            textFormat: Text.PlainText
                            color: theme.foreground
                            font.family: "monospace"
                            font.pixelSize: theme.font.small
                            topPadding: 2
                            bottomPadding: 2
                        }
                    }
                }
            }
        }
    }
    Popup {
        id: saveDialog
        width: Math.min(win.width - 32, 385)
        objectName: "saveDialog"
        parent: win
        anchors.centerIn: parent
        dim: !win.dropdown
        modal: true
        Overlay.modal: Rectangle { color: "#a0000000" }
        focus: true
        padding: 22
        background: Surface {}
        onOpened: { nameField.forceActiveFocus(); nameField.selectAll() }
        function accept() {
            if (win.ready && nameField.text.trim()) {
                backend.save(win.slot, nameField.text, !!backend.presets[win.slot - 1])
                close()
            }
        }
        ColumnLayout {
            width: saveDialog.availableWidth
            spacing: 14
            LayoutMirroring.enabled: win.rtl
            LayoutMirroring.childrenInherit: true
            RowLayout {
                Layout.fillWidth: true
                spacing: 9
                Glyph { name: "save"; implicitWidth: 21 }
                Label {
                    text: strings.t("Save preset %1").arg(win.slot)
                    color: theme.foreground
                    font.family: "monospace"
                    textFormat: Text.PlainText
                    font.pixelSize: theme.font.title
                    font.weight: Font.DemiBold
                    Layout.fillWidth: true
                }
            }
            Label {
                text: strings.t("Preset name")
                textFormat: Text.PlainText
                font.family: "monospace"
                font.pixelSize: theme.font.small
                color: win.dim
            }
            TextField {
                id: nameField
                color: theme.foreground
                font.family: "monospace"
                selectionColor: theme.foreground
                selectedTextColor: theme.background
                objectName: "presetName"
                Layout.fillWidth: true
                maximumLength: 36
                selectByMouse: true
                Layout.topMargin: -7
                Layout.preferredHeight: 42
                font.pixelSize: theme.font.body
                Accessible.name: strings.t("Preset name")
                background: Rectangle {
                    radius: Math.min(4, theme.radius)
                    color: theme.background
                    border.color: nameField.activeFocus ? theme.foreground : win.line
                    border.width: nameField.activeFocus ? 2 : 1
                }
                Material.roundedScale: theme.radius
                onAccepted: saveDialog.accept()
            }
            Note {
                text: backend.presets[win.slot - 1] ? strings.t("This replaces “%1” on this PC.").arg(backend.presets[win.slot - 1])
                    : strings.t("Store current camera settings on this PC.")
            }
            RowLayout {
                Layout.alignment: Qt.AlignRight
                PanelButton { text: strings.t("Cancel"); onClicked: saveDialog.close() }
                PanelButton {
                    primary: true
                    text: backend.presets[win.slot - 1] ? strings.t("Replace") : strings.t("Save")
                    enabled: win.ready && nameField.text.trim().length > 0
                    onClicked: saveDialog.accept()
                }
            }
        }
    }
}
