import QtQuick
import Quickshell.Io

// Hands on what a helper writes, line by line. SplitParser keeps a line in the
// shell's memory until it ends, however long it grows. This one takes each
// piece as it arrives and gives up on a line that gets too long or is not
// finished in time. After broken() it hands on nothing more until reset().
SplitParser {
    id: lines
    property int longest: 1024 * 1024
    property int patience: 5000
    property string unfinished: ""
    property bool over: false
    signal line(string text)
    signal broken()
    // Each piece is decoded by itself. The helpers write ASCII, so none ends
    // inside a character.
    splitMarker: ""
    onRead: piece => {
        let from = 0
        while (!over) {
            const end = piece.indexOf("\n", from)
            const until = end < 0 ? piece.length : end
            if (unfinished.length + until - from > longest) {
                giveUp()
                return
            }
            if (end < 0) {
                if (from === until) return
                if (!unfinished) deadline.restart()
                unfinished += piece.slice(from)
                return
            }
            const whole = unfinished + piece.slice(from, end)
            from = end + 1
            reset()
            line(whole)
        }
    }
    function reset() {
        deadline.stop()
        unfinished = ""
        over = false
    }
    function giveUp() {
        reset()
        over = true
        broken()
    }
    readonly property Timer deadline: Timer {
        interval: lines.patience
        onTriggered: lines.giveUp()
    }
}
