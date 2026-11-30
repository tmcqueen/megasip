import QtQuick
import QtQuick.Controls as QQC2

// The agent's activity, terminal style: what each tool call did, the agent's own notes
// (`say`), and joins and leaves. Shown in the dial pad's gap while an agent is joined.
Rectangle {
    id: term
    property var lines: []
    radius: 4
    color: "#101214"
    border.color: Theme.separatorColor
    border.width: 1
    clip: true

    function colorFor(kind) {
        if (kind === "say") return "#7cc4ff"
        if (kind === "error") return "#ff7a85"
        if (kind === "system") return "#9aa3ab"
        return "#e6e6e6"
    }
    function stamp(ms) {
        const d = new Date(ms)
        return String(d.getHours()).padStart(2, "0") + ":" + String(d.getMinutes()).padStart(2, "0")
             + ":" + String(d.getSeconds()).padStart(2, "0")
    }

    ListView {
        id: list
        anchors.fill: parent
        anchors.margins: Units.smallSpacing
        model: term.lines
        spacing: 2
        boundsBehavior: Flickable.StopAtBounds
        QQC2.ScrollBar.vertical: QQC2.ScrollBar { policy: QQC2.ScrollBar.AsNeeded }
        // Follow new lines unless the person has scrolled up to read.
        property bool follow: true
        onMovementEnded: follow = atYEnd
        onCountChanged: if (follow) Qt.callLater(positionViewAtEnd)
        Component.onCompleted: positionViewAtEnd()

        delegate: Text {
            required property var modelData
            width: ListView.view.width - Units.smallSpacing
            wrapMode: Text.Wrap
            font.family: Theme.fixedWidthFont.family
            font.pointSize: Theme.smallFont.pointSize
            color: term.colorFor(modelData.kind)
            text: (modelData.kind === "say" ? "# " : "> ") + modelData.text
                  + (modelData.repeat > 1 ? "  (x" + modelData.repeat + ")" : "")
            QQC2.ToolTip.text: term.stamp(modelData.t)
            QQC2.ToolTip.visible: hover.hovered
            QQC2.ToolTip.delay: 600
            HoverHandler { id: hover }
        }
    }
}
