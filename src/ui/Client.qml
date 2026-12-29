import QtQuick
import "Model.js" as Model

// The one client of `venusctl watch` in both interfaces. A host starts the
// program on launch(), carries its lines to receive() and from write(), and
// reports its end with exited(). Nothing else differs between the hosts.
Item {
    id: client
    visible: false
    property bool demoMode: false
    property bool running: false
    signal launch()
    signal write(string line)
    signal halt()

    property bool requested: false
    property bool closing: false
    property bool failed: false
    property int sequence: 0
    property var values: ({})
    property var pending: null
    // Requests wait for the first state, so none is written to a program
    // that has yet to start reading.
    readonly property bool connected: values.seq !== undefined
    readonly property var controls: pending || values.controls || ({})
    readonly property var details: values.details ?? ({})
    readonly property var firmwareUpdate: values.firmwareUpdate ?? ({})
    readonly property bool readingDetails: !!values.readingDetails
    readonly property bool online: !!values.online
    readonly property bool busy: !failed && (values.busy ?? true)
    readonly property bool demo: !!values.demo
    readonly property string video: values.video ?? ""
    readonly property string hid: values.hid ?? ""
    readonly property string error: failed ? strings.t("Camera controls unavailable. Press R to retry.") : values.error ?? ""
    readonly property bool authorizing: !!values.authorizing && requested
    readonly property bool needsAccess: !!values.needsAccess
    readonly property bool cropPending: !!values.cropPending
    readonly property bool canUndo: !!values.canUndo
    readonly property bool canRedo: !!values.canRedo
    readonly property var presets: values.presets ?? ["", "", ""]
    readonly property var matches: values.matches ?? [false, false, false]
    signal cameraChanged()
    signal unplugged()
    signal frame(string url)

    function begin() {
        requested = true
        if (closing) return
        if (connected && running) return
        startup.restart()
        if (running) return
        values = {}
        sequence = 0
        failed = false
        pending = null
        launch()
    }
    function end() {
        requested = false
        startup.stop()
        frame("")
        if (!running || closing) return
        closing = true
        farewell.restart()
        if (connected) write("close")
        else halt()
    }
    function send(op, fields) {
        if (!requested || closing || !running || !connected || failed) return false
        write(JSON.stringify(Object.assign({seq: ++sequence, op: op}, fields)))
        return true
    }
    function ready() {
        if (requested && running && !closing) write("ready")
    }
    function refresh() {
        if (failed) begin()
        else send("refresh")
    }
    function requestAccess() { send("access") }
    function readDetails() { send("details") }
    function checkFirmware() { send("checkFirmware") }
    function setMicrophone(key, value) { send("mic", {key: key, value: value}) }
    function setAuto(key, value) { send("auto", {key: key, value: value}) }
    function setTone(index, key, value) { send("tone", {index: index, channel: key, value: value}) }
    function undo() { send("undo") }
    function redo() { send("redo") }
    function save(slot, name, replace) { send("save", {slot: slot, name: name, replace: replace}) }
    function recall(slot) { send("recall", {slot: slot}) }
    function setValue(key, value) {
        if (!Number.isFinite(value) || !controls[key] || !send("set", {key: key, value: value})) return
        // Keep the thumb where the pointer released it until the core
        // echoes this edit. An older readback must never rewind a newer drag.
        const updated = Object.assign({}, controls)
        updated[key] = Object.assign({}, controls[key], {cur: value})
        pending = updated
    }
    function place(key, x, y) {
        if (!send("place", {key: key, x: x, y: y}) || key !== "crop" || !controls.crop) return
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
        if (!next) {
            if (Model.unplugged(line)) unplugged()
            return
        }
        if (next.seq < sequence) return
        startup.stop()
        const replaced = values.camera !== undefined && next.camera !== values.camera
        values = next
        pending = null
        if (replaced) cameraChanged()
    }
    function exited() {
        startup.stop()
        farewell.stop()
        const graceful = closing
        closing = false
        if (requested && !graceful) {
            values = {}
            pending = null
            failed = true
            frame("")
        } else if (requested) {
            Qt.callLater(() => { if (client.requested) client.begin() })
        }
    }
    Timer {
        id: startup
        interval: 4500
        onTriggered: {
            client.failed = true
            if (client.running) client.halt()
        }
    }
    // A final camera write may still be finishing. Never wait on it for good.
    Timer {
        id: farewell
        interval: 5000
        onTriggered: if (client.running) client.halt()
    }
}
