import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import QtQuick.Controls.Material

// All readouts share this editor. A camera supplies the valid choices and range.
Popup {
    id: editor
    objectName: "valuePicker"
    property var dial: null
    property Item source: null
    property bool rtl: false
    readonly property bool enumerated: !!dial && dial.steps.length > 0
    readonly property bool ev: !!dial && dial.key === "ev"
    // Only offer a single, explicit value the device actually supplied. The
    // normal edit path validates, confirms and records it in Undo.
    readonly property var defaultValue: dial?.defaultValue
    readonly property bool hasDefault: !!dial && Number.isFinite(defaultValue)
        && defaultValue >= dial.minimum && defaultValue <= dial.maximum
        && (!enumerated || Number.isInteger(defaultValue))
    readonly property real entered: {
        if (!input.text.trim().length)
            return NaN
        try {
            return Number.fromLocaleString(Qt.locale(strings.formatLocale), input.text)
        } catch (error) {
            return NaN
        }
    }
    readonly property bool valid: !!dial && input.acceptableInput && Number.isFinite(entered)
                                  && entered >= dial.minimum && entered <= dial.maximum
    modal: true
    focus: true
    padding: 10
    width: Math.min((parent?.width ?? 320) - 16, enumerated && dial.key !== "resolution" ? 215 : 272)
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
    Overlay.modal: Rectangle { color: "#49000000" }
    background: Rectangle {
        color: theme.background
        border.color: Qt.alpha(theme.foreground, 0.4)
        radius: theme.radius
    }
    function edit(row, button) {
        if (visible || !row.available)
            return
        dial = row
        let locale = Qt.locale(strings.formatLocale)
        locale.numberOptions = Locale.OmitGroupSeparator
        input.text = row.current.toLocaleString(locale, "f", row.decimals)
        list.currentIndex = enumerated ? Math.round(row.current) : -1
        source = button
        reposition()
        open()
    }
    // The panel can resize after a shortcut opens the editor. Follow the
    // value being edited without losing input.
    function reposition() {
        if (!source || !source.visible || !dial) {
            close()
            return
        }
        const here = source.mapToItem(parent, 0, 0)
        const below = here.y + source.height + 6
        x = Math.round(Math.min(parent.width - width - 8, Math.max(8, rtl ? here.x : here.x + source.width - width)))
        const h = implicitHeight
        const origin = below + h < parent.height - 8 ? below : here.y - h
        y = Math.round(Math.max(8, Math.min(parent.height - h - 8, origin)))
    }
    function choose(value: real) {
        if (dial && dial.available && (!backend.busy || dial.key === "resolution")) {
            dial.commit(value)
            close()
        }
    }
    function submit() {
        if (!valid)
            return
        const n = ev ? dial.minimum + Math.round((entered - dial.minimum) / dial.interval) * dial.interval : entered
        choose(n)
    }
    onOpened: {
        reposition()
        if (enumerated) {
            list.positionViewAtIndex(list.currentIndex, ListView.Center)
            list.forceActiveFocus()
        } else {
            input.forceActiveFocus()
            input.selectAll()
        }
    }
    contentItem: ColumnLayout {
        spacing: 7
        LayoutMirroring.enabled: editor.rtl
        LayoutMirroring.childrenInherit: true
        RowLayout {
            Layout.fillWidth: true
            Label {
                text: editor.dial?.title ?? ""
                color: theme.foreground
                font.family: "monospace"
                textFormat: Text.PlainText
                font.pixelSize: theme.font.body
                font.weight: Font.DemiBold
                Layout.leftMargin: 5
                Layout.fillWidth: true
                wrapMode: Text.Wrap
            }
            PanelButton {
                implicitHeight: 28
                implicitWidth: 28
                plain: true
                symbol: "close"
                hint: strings.t("Close")
                onClicked: editor.close()
            }
        }
        ListView {
            id: list
            objectName: "valueList"
            Layout.fillWidth: true
            Layout.preferredHeight: Math.min(Math.min(7, count) * 36,
                Math.max(36, (editor.parent?.height ?? 420) - (editor.hasDefault ? 142 : 98)))
            visible: editor.enumerated
            model: editor.dial?.steps ?? []
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            keyNavigationEnabled: true
            highlightMoveDuration: 0
            ScrollBar.vertical: ScrollBar {
                width: 8
                policy: list.count > 7 ? ScrollBar.AlwaysOn : ScrollBar.AlwaysOff
            }
            Keys.onReturnPressed: editor.choose(currentIndex)
            Keys.onEnterPressed: editor.choose(currentIndex)
            delegate: ItemDelegate {
                id: choice
                required property int index
                objectName: "choice" + index
                width: ListView.view.width
                height: 36
                readonly property bool selected: index === editor.dial?.current
                text: editor.dial ? editor.dial.format(index) : ""
                onClicked: editor.choose(index)
                contentItem: RowLayout {
                    Label {
                        Layout.fillWidth: true
                        text: choice.text
                        color: theme.foreground
                        textFormat: Text.PlainText
                        font.pixelSize: theme.font.body
                        font.family: "monospace"
                        elide: Text.ElideRight
                    }
                    Glyph { visible: choice.selected; name: "check"; ink: theme.foreground; implicitWidth: 16 }
                }
                background: Rectangle {
                    color: choice.ListView.isCurrentItem ? Qt.alpha(theme.foreground, 0.15)
                         : choice.hovered ? Qt.alpha(theme.foreground, 0.08) : "transparent"
                    radius: Math.min(4, theme.radius)
                }
            }
        }
        TextField {
            id: input
            color: theme.foreground
            objectName: "valueInput"
            visible: !editor.enumerated
            Layout.fillWidth: true
            Layout.preferredHeight: 43
            Accessible.name: editor.dial?.title ?? ""
            font.pixelSize: theme.font.title
            font.family: "monospace"
            selectionColor: theme.foreground
            selectedTextColor: theme.background
            inputMethodHints: Qt.ImhFormattedNumbersOnly
            selectByMouse: true
            maximumLength: 10
            validator: DoubleValidator {
                bottom: editor.dial?.minimum ?? 0
                top: editor.dial?.maximum ?? 1
                decimals: editor.dial?.decimals ?? 0
                notation: DoubleValidator.StandardNotation
                locale: Qt.locale(strings.formatLocale).name
            }
            Material.roundedScale: theme.radius
            background: Rectangle {
                color: theme.background
                border.color: input.activeFocus ? theme.foreground : Qt.alpha(theme.foreground, 0.4)
                radius: Math.min(4, theme.radius)
            }
            onAccepted: editor.submit()
        }
        Label {
            visible: !editor.enumerated
            font.family: "monospace"
            textFormat: Text.PlainText
            Layout.leftMargin: 5
            Layout.fillWidth: true
            wrapMode: Text.Wrap
            font.pixelSize: theme.font.caption
            color: Qt.alpha(theme.foreground, 0.77)
            text: editor.dial ? editor.dial.format(editor.dial.minimum) + "  –  " + editor.dial.format(editor.dial.maximum) : ""
        }
        PanelButton {
            objectName: "valueDefault"
            visible: editor.hasDefault
            text: visible ? strings.t("Default · %1").arg(editor.dial.format(editor.defaultValue)) : ""
            implicitHeight: 30
            Layout.fillWidth: true
            enabled: editor.hasDefault && editor.dial.available && !backend.busy
                     && Math.abs(editor.dial.current - editor.defaultValue) > 0.0001
            onClicked: editor.choose(editor.defaultValue)
        }
        RowLayout {
            visible: !editor.enumerated
            Layout.topMargin: 4
            Layout.fillWidth: true
            PanelButton { text: strings.t("Cancel"); Layout.fillWidth: true; onClicked: editor.close() }
            PanelButton {
                objectName: "valueApply"
                text: strings.t("Apply")
                primary: true
                Layout.fillWidth: true
                enabled: editor.valid && !backend.busy
                onClicked: editor.submit()
            }
        }
    }
}
