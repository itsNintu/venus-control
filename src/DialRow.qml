import QtQuick
import QtQuick.Layouts
import QtQuick.Controls

ColumnLayout {
    id: row
    property bool hero: false
    property bool paired: false
    property string shortTitle: title
    property string unavailableHint: ""
    property bool inBar: false
    property string statusText: ""
    property string key: ""
    property string title: ""
    property var picker: null
    property var spec: backend.controls[key] || ({})
    property var defaultValue: spec.def
    property string suffix: ""
    property string prefix: ""
    property int decimals: 0
    property bool available: spec.enable === 1
    property bool showAuto: spec.isAuto === 0 || spec.isAuto === 1
    property var steps: spec.list || []
    property real current: spec.cur ?? 0
    property real minimum: steps.length ? 0 : spec.min ?? 0
    property real maximum: steps.length ? steps.length - 1 : spec.max ?? 1
    property real interval: steps.length ? 1 : spec.step ?? 1
    property bool custom: false
    property string idBase: key
    signal edited(real number)
    readonly property bool hasValue: custom || spec.cur !== undefined
    visible: hero || hasValue
    opacity: hero || available ? 1 : 0.54
    spacing: hero ? Math.round(9 * theme.scale) : 0
    Layout.fillWidth: true
    Layout.preferredWidth: paired ? 1 : -1
    HoverHandler { id: overRow }
    ToolTip.visible: !row.available && overRow.hovered && row.unavailableHint !== ""
    ToolTip.text: row.unavailableHint
    ToolTip.delay: 350
    function format(n: real): string {
        const lang = strings.language
        // Avoid thousands separators in camera settings such as 5200 K.
        let locale = Qt.locale(strings.formatLocale)
        locale.numberOptions = Locale.OmitGroupSeparator
        const value = steps.length ? steps[Math.round(n)] || "" :
                                      Number(n).toLocaleString(locale, "f", decimals)
        return prefix + value + suffix
    }
    function commit(n: real) {
        if (!available || !Number.isFinite(n) || (custom && backend.busy))
            return
        n = Math.max(minimum, Math.min(maximum, n))
        if (custom)
            edited(n)
        else
            backend.setValue(key, n)
    }
    function focusControl() {
        slider.forceActiveFocus(Qt.ShortcutFocusReason)
    }
    function edit(anchor) {
        if (picker && available && !backend.busy)
            picker.edit(row, anchor || readout)
    }
    function nudge(direction: int) {
        const ratio = (current - minimum) / interval
        const tick = direction > 0 ? Math.floor(ratio + 0.00001) + 1 : Math.ceil(ratio - 0.00001) - 1
        commit(minimum + tick * interval)
    }
    component Nudge: PanelButton {
        implicitWidth: Math.round((row.hero ? 26 : 21) * theme.scale)
        implicitHeight: implicitWidth
        symbolSize: theme.font.title
        plain: true
        opacity: visualFocus || hovered || overRow.hovered ? enabled ? 0.9 : 0.32 : 0
        autoRepeat: true
        autoRepeatDelay: 425
        autoRepeatInterval: 110
    }
    RowLayout {
        Layout.fillWidth: true
        spacing: row.paired ? 4 : Math.round(4 * theme.scale)
        Glyph {
            objectName: row.hero ? "cameraIcon" : ""
            visible: row.hero
            name: "webcam"
            implicitWidth: theme.font.display
            Layout.rightMargin: Math.round(theme.font.display / 6 + 10 * theme.scale)
        }
        ColumnLayout {
            Layout.fillWidth: true
            Layout.preferredWidth: row.paired ? 1 : -1
            spacing: Math.round(2 * theme.scale)
            TextMetrics { id: fullTitle; font: label.font; text: row.title }
            Text {
                id: label
                Layout.fillWidth: true
                textFormat: Text.PlainText
                text: row.hero ? "VenusLiv Air" : row.paired && fullTitle.advanceWidth > width
                    ? row.shortTitle : row.title
                horizontalAlignment: Text.AlignLeft
                color: row.paired && !overRow.hovered ? Qt.alpha(theme.foreground, 0.68) : theme.foreground
                font.family: "monospace"
                font.pixelSize: row.hero ? theme.font.title : theme.font.small
                font.bold: !row.paired
                wrapMode: Text.Wrap
                TapHandler { enabled: row.paired && row.available; onTapped: row.edit() }
                HoverHandler { enabled: row.paired && row.available; cursorShape: Qt.PointingHandCursor }
            }
            Text {
                objectName: "connection"
                visible: row.hero
                Layout.fillWidth: true
                textFormat: Text.PlainText
                text: row.statusText || (backend.demo ? strings.t("Demo mode") : backend.online ? strings.t("USB connected")
                     : backend.busy ? strings.t("Connecting…") : strings.t("Offline"))
                color: Qt.alpha(theme.foreground, 0.7)
                font.family: "monospace"
                font.capitalization: Font.AllUppercase
                font.pixelSize: theme.font.caption
                font.letterSpacing: LayoutMirroring.enabled ? 0 : 1.2
                font.bold: true
                elide: Text.ElideRight
                ToolTip.text: backend.video + "   " + backend.hid
                ToolTip.visible: overConnection.hovered && !!backend.video
                HoverHandler { id: overConnection }
            }
        }
        RowLayout {
            visible: row.hasValue && (!row.paired || row.width >= Math.round(285 * theme.scale))
            spacing: 0
            Nudge {
                objectName: row.idBase + "Minus"
                symbol: "minus"
                enabled: row.available && row.current > row.minimum + 0.000001
                Accessible.name: strings.t("Decrease %1").arg(row.title)
                onClicked: row.nudge(-1)
            }
            Nudge {
                objectName: row.idBase + "Plus"
                symbol: "plus"
                enabled: row.available && row.current < row.maximum - 0.000001
                Accessible.name: strings.t("Increase %1").arg(row.title)
                onClicked: row.nudge(1)
            }
        }
        PanelButton {
            objectName: row.idBase + "Auto"
            visible: row.showAuto
            selected: row.spec.isAuto === 0
            text: row.paired || selected ? strings.t("Auto") : strings.t("Manual")
            hint: selected ? strings.t("Switch to manual") : strings.t("Switch to automatic")
            Accessible.name: row.title + " · " + hint
            Accessible.checkable: true
            Accessible.checked: selected
            implicitWidth: contentItem.implicitWidth + (row.paired ? 10 : 14)
            implicitHeight: Math.round((row.paired ? 17 : 20) * theme.scale)
            typeSize: theme.font.caption
            ink: Qt.alpha(theme.foreground, !row.paired || selected || hovered || visualFocus ? 1 : 0.6)
            enabled: row.available
            onClicked: if (!backend.busy) backend.setAuto(row.key, row.spec.isAuto !== 0)
        }
        PanelButton {
            id: readout
            Layout.leftMargin: row.paired && row.showAuto ? Math.round(4 * theme.scale) : 0
            objectName: row.idBase + "Readout"
            visible: row.hasValue
            text: row.format(slider.pressed ? slider.value : row.current)
            hint: strings.t("Set %1").arg(row.title)
            Accessible.name: row.title + " · " + text
            implicitHeight: row.hero ? valueText.implicitHeight : Math.round(21 * theme.scale)
            implicitWidth: Math.max(row.hero ? 0 : theme.font.body * (row.paired ? 2 : 5), valueText.implicitWidth)
            enabled: row.available
            plain: true
            leftPadding: 0
            rightPadding: 0
            opacity: 1
            onClicked: row.edit()
            contentItem: Text {
                id: valueText
                objectName: row.idBase + "Value"
                color: Qt.alpha(theme.foreground, row.hero || row.paired || readout.hovered || slider.pressed ? 1 : 0.77)
                text: readout.text
                textFormat: Text.PlainText
                horizontalAlignment: Text.AlignRight
                verticalAlignment: Text.AlignVCenter
                font.family: "monospace"
                font.pixelSize: row.hero ? theme.font.large : theme.font.small
                font.bold: row.hero
            }
        }
    }
    Slider {
        id: slider
        objectName: row.idBase + "Slider"
        visible: row.hasValue
        Accessible.name: row.title
        Accessible.description: row.available ? "" : row.unavailableHint
        Layout.fillWidth: true
        Layout.preferredHeight: row.paired ? Math.max(16, Math.round(15 * theme.scale)) : Math.max(20, Math.round(19 * theme.scale))
        leftPadding: 0
        rightPadding: 0
        enabled: row.available
        from: row.minimum
        to: row.maximum
        stepSize: row.interval
        snapMode: Slider.SnapAlways
        HoverHandler { cursorShape: Qt.PointingHandCursor }
        property bool touched: false
        Binding on value {
            value: row.current
            when: !slider.pressed && !slider.touched
            restoreMode: Binding.RestoreNone
        }
        onMoved: {
            touched = true
            if (!pressed) {
                row.commit(value)
                touched = false
            }
        }
        onPressedChanged: {
            if (!pressed && touched) {
                row.commit(value)
                touched = false
            }
        }
        background: Rectangle {
            x: row.hero || row.paired ? 0 : slider.handle.width / 2
            y: Math.round((slider.height - height) / 2)
            width: slider.availableWidth - 2 * x
            height: {
                if (row.paired) return Math.max(2, Math.round(2 * theme.scale))
                if (row.inBar) return Math.round(4 * theme.scale)
                return row.hero ? Math.round(8 * theme.scale) : Math.max(4, Math.round(3 * theme.scale))
            }
            radius: height / 2
            color: Qt.alpha(theme.foreground, row.hero ? 0.12 : 0.18)
            Rectangle {
                x: slider.mirrored ? parent.width - width : 0
                width: row.paired ? slider.handle.width / 2 + slider.position * (parent.width - slider.handle.width)
                                  : slider.position * parent.width
                height: parent.height
                color: Qt.alpha(theme.foreground, row.paired && !overRow.hovered ? 0.68 : 1)
                radius: parent.radius
            }
        }
        handle: Rectangle {
            x: Math.round(slider.visualPosition * (slider.availableWidth - width))
            y: Math.round((slider.height - height) / 2)
            width: {
                if (row.paired) return Math.max(8, Math.round(7 * theme.scale))
                if (row.inBar) return Math.round(10 * theme.scale)
                if (row.hero) return slider.hovered || slider.pressed ? 4 : 2
                return Math.max(14, Math.round(12 * theme.scale))
            }
            height: row.hero && !row.inBar ? Math.round(13 * theme.scale) : width
            color: Qt.alpha(theme.foreground, row.hero && !row.inBar && !slider.hovered && !slider.visualFocus ? 0.68 : 1)
            radius: row.hero && !row.inBar ? 0 : width / 2
            border.width: row.hero || row.paired ? 0 : 2
            border.color: theme.background
            scale: slider.pressed || slider.visualFocus || slider.hovered ? 1.15 : 1
            Rectangle {
                anchors.fill: parent
                anchors.margins: -3
                visible: slider.visualFocus
                color: "transparent"
                border.color: theme.foreground
                radius: row.hero && !row.inBar ? 0 : width / 2
            }
        }
    }
}
