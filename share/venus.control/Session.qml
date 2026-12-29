import QtQuick
import Quickshell.Io
import "ui" as Venus

// A private pipe to the camera core for this opening of the dropdown. No
// IPC listener, shell command interpolation or idle service.
Venus.Client {
    id: session
    running: helper.running
    onLaunch: helper.running = true
    onWrite: line => helper.write(line + "\n")
    onHalt: helper.running = false
    Process {
        id: helper
        command: ["venusctl", session.demoMode ? "demo" : "watch"]
        stdinEnabled: true
        stdout: SplitParser { onRead: line => session.receive(line) }
        onExited: session.exited()
    }
}
