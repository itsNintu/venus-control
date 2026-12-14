import QtQuick
import Quickshell.Io
import "Model.js" as Model

// A single, private pipe to the app's camera backend for this opening of
// the dropdown. No IPC listener, shell command interpolation or idle service.
Item {
    id: session
    visible: false
    property bool demoMode: false
    property bool requested: false
    property bool closing: false
    property bool failed: false
    property string failureText: ""
    property int sequence: 0
    property var values: ({})
    property var pending: null
    readonly property var controls: pending || values.controls || ({})
    readonly property var details: values.details ?? ({})
    readonly property var firmwareUpdate: values.firmwareUpdate ?? ({})
    readonly property bool readingDetails: !!values.readingDetails
    readonly property bool online: !!values.online
    readonly property bool busy: !failed && (values.busy ?? true)
    readonly property bool demo: !!values.demo
    readonly property string video: values.video ?? ""
    readonly property string hid: values.hid ?? ""
    readonly property string error: failed ? failureText : values.error ?? ""
    readonly property bool authorizing: !!values.authorizing && requested
    readonly property bool needsAccess: !!values.needsAccess
    readonly property bool cropPending: !!values.cropPending
    readonly property bool canUndo: !!values.canUndo
    readonly property bool canRedo: !!values.canRedo
    readonly property var presets: values.presets ?? ["", "", ""]
    readonly property var matches: values.matches ?? [false, false, false]
    signal cameraChanged()
    signal frame(string url)

    function begin() {
        requested = true
        if (closing || helper.running) return
        values = {}
        sequence = 0
        failed = false
        pending = null
        helper.running = true
        startup.restart()
    }
    function end() {
        requested = false
        startup.stop()
        frame("")
        if (helper.running && !closing) {
            closing = true
            helper.write('["close"]\n')
        }
    }
    function send(...args) {
        if (!requested || closing || !helper.running || failed) return false
        helper.write(JSON.stringify([++sequence].concat(args)) + "\n")
        return true
    }
    function ready() {
        if (requested && helper.running && !closing) helper.write('["ready"]\n')
    }
    function refresh() {
        if (failed) begin()
        else send("refresh")
    }
    function requestAccess() { send("access") }
    function readDetails() { send("details") }
    function checkFirmware() { send("checkFirmware") }
    function setMicrophone(key, value) { send("mic", key, value) }
    function setAuto(key, value) { send("auto", key, value) }
    function setTone(index, key, value) { send("tone", index, key, value) }
    function undo() { send("undo") }
    function redo() { send("redo") }
    function save(slot, name, replace) { send("save", slot, name, replace) }
    function recall(slot) { send("recall", slot) }
    function setValue(key, value) {
        if (!Number.isFinite(value) || !controls[key] || !send("set", key, value)) return
        // Keep the thumb where the pointer released it until the backend
        // echoes this edit. An older readback must never rewind a newer drag.
        const updated = Object.assign({}, controls)
        updated[key] = Object.assign({}, controls[key], {cur: value})
        pending = updated
    }
    function place(key, x, y) {
        if (!send("place", key, x, y) || key !== "crop" || !controls.crop) return
        const c = controls.crop
        function axis(fraction, base, size) {
            const half = Math.floor(size / 2)
            return Math.max(half, Math.min(base - half, Math.round(fraction * base)))
        }
        const moved = Object.assign({}, c, {cx: axis(x, c.baseWidth, c.cw), cy: axis(y, c.baseHeight, c.ch)})
        pending = Object.assign({}, controls, {crop: moved})
    }
    function receive(line) {
        if (!requested || closing) return
        if (line.startsWith("@")) {
            const picture = Model.picture(line)
            if (picture) frame(picture)
            else ready()
            return
        }
        const next = Model.snapshot(line)
        if (!next || next.serial < sequence) return
        startup.stop()
        const replaced = values.camera !== undefined && next.camera !== values.camera
        values = next
        pending = null
        if (replaced) cameraChanged()
    }
    Timer {
        id: startup
        interval: 4500
        onTriggered: {
            session.failed = true
            if (helper.running) helper.running = false
        }
    }
    Process {
        id: helper
        command: session.demoMode ? ["venus", "widget", "--demo"] : ["venus", "widget"]
        stdinEnabled: true
        stdout: SplitParser { onRead: line => session.receive(line) }
        onExited: {
            startup.stop()
            const graceful = session.closing
            session.closing = false
            if (session.requested && !graceful) {
                session.values = {}
                session.pending = null
                session.failed = true
                session.frame("")
            } else if (session.requested) {
                Qt.callLater(() => { if (session.requested) session.begin() })
            }
        }
    }
}
