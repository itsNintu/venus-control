import QtQuick

// The live picture in both interfaces. Monitor.qml places it. Only JPEG
// data held in memory is shown: never a file, an address or a camera string.
Image {
    id: preview
    readonly property bool running: !!backend.values.running && backend.requested && !backend.closing
    // Loading the next picture must not hide the monitor or resize the card
    // between frames.
    property bool presented: false
    readonly property bool live: running && presented
    readonly property bool configuring: !!backend.values.configuring
    readonly property string error: backend.values.previewError ?? ""
    readonly property var videoModes: backend.values.videoModes ?? {current: {}, modes: [], error: ""}
    property string picture: ""
    // The core scales each frame while decoding it, so ask for the pixels
    // this monitor shows and no more. Only the window knows a fractional
    // scale: the screen rounds it up.
    readonly property real density: Window.window?.devicePixelRatio ?? Screen.devicePixelRatio
    function fit() {
        const wide = Math.ceil(width * density), high = Math.ceil(height * density)
        if (wide > 0 && high > 0) backend.send("size", {width: wide, height: high})
    }
    function start() {
        fit()
        backend.send("start")
    }
    function stop() { backend.send("stop") }
    function setResolution(id) { backend.send("resolution", {id: id}) }
    function refreshModes() { backend.send("modes") }
    function show(url) {
        // The same picture again would load nothing, and so report nothing.
        if (url && url === picture) return backend.ready()
        picture = url
        source = url
    }
    onRunningChanged: if (!running) { presented = false; show("") }
    onWidthChanged: if (running) resize.restart()
    onHeightChanged: if (running) resize.restart()
    onDensityChanged: if (running) resize.restart()
    onStatusChanged: {
        if (status === Image.Ready) presented = true
        if (status === Image.Ready || status === Image.Error) backend.ready()
    }
    fillMode: Image.PreserveAspectFit
    cache: false
    asynchronous: true
    retainWhileLoading: true
    Connections {
        target: backend
        function onFrame(url) { preview.show(url) }
    }
    Timer {
        id: resize
        interval: 120
        onTriggered: if (preview.running) preview.fit()
    }
}
