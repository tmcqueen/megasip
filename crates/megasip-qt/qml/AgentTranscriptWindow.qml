import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import QtQuick.Dialogs as Dialogs

// The agent transcript popped out of the dial pad: bigger, with its own font size, the
// time of every line, copy and save. Closing it puts the transcript back in the dial pad.
QQC2.ApplicationWindow {
    id: win
    required property var phone
    property var agentState: ({ agent: null, log: [] })
    property var settings: ({})

    readonly property int fontSize: settings.agentLogFontSize || 0
    readonly property int shownSize: fontSize > 0 ? fontSize : Math.round(Theme.smallFont.pointSize)
    property string saved: ""
    property string error: ""

    title: (agentState.agent ? agentState.agent.name + " - " : "") + "Agent transcript - MegaSIP"
    width: Units.gridUnit * 34
    height: Units.gridUnit * 26
    minimumWidth: Units.gridUnit * 18
    minimumHeight: Units.gridUnit * 10
    visible: false
    color: Theme.backgroundColor

    function setSize(pt) {
        phone.setAgentLogFontSize(Math.max(6, Math.min(48, pt)))
    }
    function stampName() {
        const d = new Date()
        const p = n => String(n).padStart(2, "0")
        return "megasip-agent-" + d.getFullYear() + p(d.getMonth() + 1) + p(d.getDate())
               + "-" + p(d.getHours()) + p(d.getMinutes()) + ".txt"
    }

    Shortcut { sequences: [StandardKey.ZoomIn, "Ctrl+="]; onActivated: win.setSize(win.shownSize + 1) }
    Shortcut { sequence: StandardKey.ZoomOut; onActivated: win.setSize(win.shownSize - 1) }
    Shortcut { sequence: "Ctrl+0"; onActivated: win.phone.setAgentLogFontSize(0) }
    Shortcut { sequence: StandardKey.Save; onActivated: saveDialog.open() }

    header: QQC2.ToolBar {
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: Units.smallSpacing
            anchors.rightMargin: Units.smallSpacing
            spacing: Units.smallSpacing
            QQC2.Label { text: "Font size" }
            QQC2.SpinBox {
                from: 6; to: 48
                value: win.shownSize
                editable: true
                onValueModified: win.setSize(value)
            }
            QQC2.ToolButton {
                icon.name: "edit-undo"
                enabled: win.fontSize > 0
                onClicked: win.phone.setAgentLogFontSize(0)
                QQC2.ToolTip.text: "Default size"
                QQC2.ToolTip.visible: hovered
            }
            QQC2.CheckBox {
                id: times
                text: "Times"
                checked: true
            }
            Item { Layout.fillWidth: true }
            QQC2.ToolButton {
                text: "Copy all"
                icon.name: "edit-copy"
                display: QQC2.AbstractButton.TextBesideIcon
                onClicked: log.copyAll()
            }
            QQC2.ToolButton {
                text: "Save…"
                icon.name: "document-save"
                display: QQC2.AbstractButton.TextBesideIcon
                onClicked: saveDialog.open()
            }
            QQC2.ToolButton {
                text: "Dock"
                icon.name: "view-restore"
                display: QQC2.AbstractButton.TextBesideIcon
                onClicked: win.close()
                QQC2.ToolTip.text: "Put the transcript back in the dial pad"
                QQC2.ToolTip.visible: hovered
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Units.smallSpacing
        spacing: Units.smallSpacing
        InlineMessage {
            Layout.fillWidth: true
            visible: win.error.length > 0 || win.saved.length > 0
            type: win.error.length > 0 ? "error" : "positive"
            text: win.error.length > 0 ? win.error : "Saved to " + win.saved
            showCloseButton: true
            onClosed: { win.error = ""; win.saved = "" }
        }
        AgentLog {
            id: log
            Layout.fillWidth: true
            Layout.fillHeight: true
            lines: win.agentState.log || []
            fontSize: win.shownSize
            showTimes: times.checked
        }
        QQC2.Label {
            Layout.fillWidth: true
            visible: !win.agentState.agent
            text: (win.agentState.log || []).length > 0
                  ? "The agent has left. This is its last session's transcript until another agent joins."
                  : "No agent has joined yet."
            font: Theme.smallFont
            opacity: 0.7
            wrapMode: Text.Wrap
        }
    }

    Dialogs.FileDialog {
        id: saveDialog
        title: "Save the agent transcript"
        fileMode: Dialogs.FileDialog.SaveFile
        defaultSuffix: "txt"
        nameFilters: ["Text files (*.txt)", "All files (*)"]
        onAccepted: {
            const err = win.phone.saveAgentTranscript(selectedFile.toString())
            win.error = err
            win.saved = err ? "" : decodeURIComponent(selectedFile.toString().replace(/^file:\/\/\/?(?=[A-Za-z]:)|^file:\/\//, ""))
        }
        onVisibleChanged: {
            const dir = currentFolder.toString()
            if (visible && dir.length > 0) selectedFile = dir.replace(/\/$/, "") + "/" + win.stampName()
        }
    }
}
