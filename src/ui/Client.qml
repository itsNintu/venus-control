import QtQuick
import "Model.js" as Model

// The one client of `venusctl watch` in both interfaces. A host starts the
// program on launch(), carries its lines to receive() and from write(), stops
// it on halt() and reports its end with exited(). It keeps `running` true from
// the moment the program is asked for until it has gone, whether or not it
// ever started. Nothing else differs between the hosts.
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
    // The last request the program is known to have read.
    property int reached: 0
    property var values: ({})
    property var pending: null
    // Whether the program has sent a state since it was last started.
    readonly property bool connected: values.seq !== undefined
    // Requests made before then, in the order they were made. None is written
    // to a program that has yet to start reading, and none outlives the wish
    // for a session or a session that failed.
    property var held: []
    property bool warned: false
    readonly property var controls: pending || values.controls || ({})
    readonly property var details: values.details ?? ({})
    readonly property var firmwareUpdate: values.firmwareUpdate ?? ({})
    readonly property bool readingDetails: !!values.readingDetails
    readonly property bool online: !!values.online
    // Opened again while the last session is still closing, what is on show
    // is that session's and no longer to be changed.
    readonly property bool busy: !failed && ((closing && requested) || (values.busy ?? true))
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
        // The next program starts once the last has gone: see exited().
        if (closing) return
        if (running) {
            if (failed) {
                // One that never answered has been told to go. Wait for that.
                failed = false
                closing = true
                farewell.restart()
            } else if (!connected) {
                startup.restart()
            }
            return
        }
        values = {}
        sequence = 0
        reached = 0
        failed = false
        pending = null
        warned = false
        startup.restart()
        launch()
    }
    function end() {
        requested = false
        startup.stop()
        answer.stop()
        held = []
        frame("")
        if (!running || closing) return
        closing = true
        farewell.restart()
        // A program that is reading finishes its last camera write first.
        if (connected) write("close")
        else halt()
    }
    // True once the request is written. One made while a session is on its
    // way is kept for it instead.
    function send(op, fields) {
        if (!requested || failed) return false
        for (const name in fields) {
            // The core ends the session over a number that is not one.
            if (typeof fields[name] === "number" && !Number.isFinite(fields[name])) return false
        }
        const request = JSON.stringify(Object.assign({op: op}, fields))
        if (running && !closing && connected) {
            post(request)
            return true
        }
        // Nobody makes this many by hand before a program has started.
        if (held.length < 16 && !held.includes(request)) held.push(request)
        return false
    }
    function post(request) {
        if (!answer.running) answer.start()
        write(JSON.stringify(Object.assign({seq: ++sequence}, JSON.parse(request))))
    }
    function ready() {
        if (requested && running && !closing && !failed) write("ready")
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
        if (!Number.isFinite(x) || !Number.isFinite(y)) return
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
        if (!requested || closing || failed) return
        if (line.startsWith("@")) {
            const picture = Model.picture(line)
            if (picture) frame(picture)
            else ready()
            return
        }
        const next = Model.snapshot(line)
        if (!next) {
            if (Model.unplugged(line)) {
                unplugged()
            } else if (!warned) {
                // Say so once, and never what it was: it may name the camera.
                warned = true
                console.warn("Venus Control: the camera core sent a state this interface cannot read.")
            }
            return
        }
        if (next.seq > reached) {
            reached = next.seq
            answer.restart()
        }
        if (next.seq < sequence) return
        startup.stop()
        answer.stop()
        const replaced = values.camera !== undefined && next.camera !== values.camera
        values = next
        pending = null
        const waiting = held
        held = []
        for (const request of waiting) post(request)
        if (replaced) cameraChanged()
    }
    // The session is over until it is asked for again.
    function fail() {
        answer.stop()
        values = {}
        pending = null
        held = []
        failed = true
        frame("")
    }
    // The program can no longer be made sense of, or does not answer.
    function abandon() {
        if (requested && !closing) fail()
        if (running) halt()
    }
    function exited() {
        startup.stop()
        answer.stop()
        farewell.stop()
        const asked = closing
        closing = false
        if (!requested) return
        // Wanted again while the last one was closing: start afresh once the
        // host has let go of it.
        if (asked) Qt.callLater(() => { if (client.requested) client.begin() })
        else fail()
    }
    Timer {
        id: startup
        interval: 4500
        onTriggered: client.abandon()
    }
    // The core says at once that it has read a request, however long the work
    // takes. What is on show must not outlive one that has stopped listening.
    Timer {
        id: answer
        interval: 6000
        onTriggered: client.abandon()
    }
    // A final camera write may still be finishing. Never wait on it for good.
    Timer {
        id: farewell
        interval: 5000
        onTriggered: if (client.running) client.halt()
    }
}
