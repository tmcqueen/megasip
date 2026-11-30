import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts

// The agent button's dialog. With no agent joined: how to connect one, with the prompt
// to copy. With one joined: who it says it is, and a way to disconnect it.
ModalDialog {
    id: dlg
    required property var phone
    property var agent: null
    preferredWidth: Units.gridUnit * 22
    title: agent ? "Agent connected" : "Connect an agent"
    standardButtons: QQC2.Dialog.Close
    property string prompt: ""
    property bool copied: false
    onAboutToShow: { prompt = phone.agentJoinPrompt(); copied = false }

    function since(s) {
        if (!s) return ""
        const d = new Date(s * 1000)
        return d.toLocaleTimeString(Qt.locale(), Locale.ShortFormat)
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: Units.largeSpacing

        // Not connected
        ColumnLayout {
            Layout.fillWidth: true
            visible: !dlg.agent
            spacing: Units.smallSpacing
            QQC2.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                text: "An AI agent can use this window over MCP to place calls, send DTMF and pull call quality reports while you watch. Paste this into your agent:"
            }
            QQC2.TextArea {
                id: promptText
                Layout.fillWidth: true
                readOnly: true
                selectByMouse: true
                wrapMode: TextEdit.Wrap
                text: dlg.prompt
                font: Theme.smallFont
            }
            RowLayout {
                Layout.fillWidth: true
                QQC2.Label {
                    Layout.fillWidth: true
                    text: "Session " + dlg.phone.sessionId()
                    font: Theme.smallFont
                    opacity: 0.7
                }
                QQC2.Button {
                    icon.name: dlg.copied ? "dialog-ok-apply" : "edit-copy"
                    text: dlg.copied ? "Copied" : "Copy prompt"
                    onClicked: {
                        promptText.selectAll()
                        promptText.copy()
                        promptText.deselect()
                        dlg.copied = true
                    }
                }
            }
        }

        // Connected
        ColumnLayout {
            Layout.fillWidth: true
            visible: !!dlg.agent
            spacing: Units.smallSpacing
            QQC2.Label {
                Layout.fillWidth: true
                text: dlg.agent ? dlg.agent.name : ""
                font.pointSize: Theme.defaultFont.pointSize * 1.3
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }
            QQC2.Label {
                Layout.fillWidth: true
                visible: !!(dlg.agent && dlg.agent.client)
                text: dlg.agent && dlg.agent.client
                      ? "Client: " + dlg.agent.client + (dlg.agent.clientVersion ? " " + dlg.agent.clientVersion : "")
                      : ""
                elide: Text.ElideRight
            }
            QQC2.Label {
                Layout.fillWidth: true
                text: dlg.agent ? "Joined at " + dlg.since(dlg.agent.since) + ", session " + dlg.phone.sessionId() : ""
            }
            QQC2.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                font: Theme.smallFont
                opacity: 0.7
                text: "The agent and its software report these names themselves; MegaSIP can't check them. Everything it does shows in the log on the dial pad."
            }
            QQC2.Button {
                Layout.alignment: Qt.AlignRight
                icon.name: "system-log-out"
                text: "Disconnect agent"
                onClicked: { dlg.phone.disconnectAgent(); dlg.close() }
            }
        }
    }
}
