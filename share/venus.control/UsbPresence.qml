import QtQuick
import Qt.labs.folderlistmodel
import Quickshell.Io

// udev updates the seat directory on USB add/remove. Only the kernel's
// public product tuple is needed here. No polling or helper process.
Instantiator {
    id: devices
    property string rootPath: ""
    property bool connected: false
    // The model clears and refills even when a different USB device changes.
    // Let the new delegates finish before dismissing an open panel.
    readonly property Timer settle: Timer {
        interval: 250
        onTriggered: devices.connected = devices.found
    }
    onFoundChanged: settle.restart()
    readonly property bool found: {
        for (let i = 0; i < count; ++i) {
            if ((objectAt(i) as UsbDevice)?.matches) return true
        }
        return false
    }
    model: FolderListModel {
        folder: "file://" + devices.rootPath + "/run/udev/tags/seat"
        nameFilters: ["c189:*"]
        showDirs: false
    }
    delegate: UsbDevice {}
    component UsbDevice: FileView {
        required property string fileName
        path: /^c189:\d+$/.test(fileName)
              ? devices.rootPath + "/sys/dev/char/" + fileName.slice(1) + "/uevent" : ""
        printErrors: false
        readonly property bool matches: /^PRODUCT=3547\/0*501\//mi.test(text())
    }
}
