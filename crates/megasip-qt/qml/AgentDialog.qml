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
    // Nearer the top than centred, so it clears the dial pad; never past the window.
    anchors.centerIn: undefined
    x: parent ? Math.round((parent.width - width) / 2) : 0
    y: parent ? Math.max(Units.largeSpacing, Math.min(Units.gridUnit * 5, parent.height - height - Units.largeSpacing)) : 0
    // The X (and Esc) close it; every style gets the same header, so no Close button.
    header: RowLayout {
        spacing: Units.smallSpacing
        QQC2.Label {
            Layout.fillWidth: true
            Layout.leftMargin: dlg.leftPadding
            Layout.topMargin: Units.smallSpacing
            text: dlg.title
            font.pointSize: Theme.defaultFont.pointSize * 1.3
            elide: Text.ElideRight
        }
        QQC2.ToolButton {
            Layout.rightMargin: Units.smallSpacing
            Layout.topMargin: Units.smallSpacing
            icon.name: "dialog-close"
            display: QQC2.AbstractButton.IconOnly
            text: "Close"
            onClicked: dlg.close()
            QQC2.ToolTip.text: "Close (Esc)"
            QQC2.ToolTip.visible: hovered
        }
    }
    property string prompt: ""
    property bool copied: false
    onAboutToShow: { prompt = phone.agentJoinPrompt(); copied = false }

    function since(s) {
        if (!s) return ""
        const d = new Date(s * 1000)
        return d.toLocaleTimeString(Qt.locale(), Locale.ShortFormat)
    }

    // Sized by its width, so wrapped text reports its real height and the dialog grows
    // to fit it (anchors.fill left the dialog at the one-line height).
    ColumnLayout {
        width: dlg.availableWidth
        spacing: Units.largeSpacing

        // Not connected
        ColumnLayout {
            Layout.fillWidth: true
            visible: !dlg.agent
            spacing: Units.smallSpacing
            QQC2.Label {
                Layout.fillWidth: true
                Layout.preferredWidth: dlg.availableWidth
                wrapMode: Text.Wrap
                text: "An AI agent can use this window over MCP to place calls, send DTMF and pull call quality reports while you watch. Paste this into your agent:"
            }
            // Scrolls if a small window can't show it all.
            QQC2.ScrollView {
                Layout.fillWidth: true
                Layout.preferredHeight: Math.min(promptText.implicitHeight, Units.gridUnit * 10)
                QQC2.ScrollBar.horizontal.policy: QQC2.ScrollBar.AlwaysOff
                QQC2.TextArea {
                    id: promptText
                    readOnly: true
                    selectByMouse: true
                    wrapMode: TextEdit.Wrap
                    text: dlg.prompt
                    font: Theme.smallFont
                }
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
                Layout.preferredWidth: dlg.availableWidth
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
