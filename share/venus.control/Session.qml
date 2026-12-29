import QtQuick
import Quickshell.Io
import "ui" as Venus

// A private pipe to the camera core for this opening of the dropdown. No
// IPC listener, shell command interpolation or idle service.
Venus.Client {
    id: session
    // Quickshell counts a program as running only once it has started, and
    // says nothing of the end of one that never did. The client is to know
    // of it from the moment it asks until it has gone.
    property bool asked: false
    running: asked
    function ended() {
        if (!asked) return
        asked = false
        exited()
    }
    onLaunch: {
        asked = true
        helper.running = true
    }
    onWrite: line => helper.write(line + "\n")
    onHalt: {
        helper.running = false
        // Nothing is left to end of one stopped before it was started.
        if (!helper.running) ended()
    }
    Process {
        id: helper
        command: ["venusctl", session.demoMode ? "demo" : "watch"]
        stdinEnabled: true
        stdout: SplitParser { onRead: line => session.receive(line) }
        onExited: session.ended()
        // The only word of a program that could not be started.
        onRunningChanged: if (!running) session.ended()
    }
}
