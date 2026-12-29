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
        output.reset()
        overdue.stop()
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
        if (helper.running) overdue.restart()
        // Nothing is left to end of one stopped before it was started.
        else ended()
    }
    Process {
        id: helper
        command: ["venusctl", session.demoMode ? "demo" : "watch"]
        stdinEnabled: true
        stdout: Lines {
            id: output
            onLine: text => session.receive(text)
            onBroken: session.abandon()
        }
        onExited: session.ended()
        // The only word of a program that could not be started.
        onRunningChanged: if (!running) session.ended()
    }
    // Told to stop, the core leaves within 2.5 s. One that has not is stuck.
    Timer {
        id: overdue
        interval: 4000
        onTriggered: helper.signal(9)
    }
}
