import QtQuick
import QtQuick.Controls as QQC2

// The agent's activity, terminal style: what each tool call did, the agent's own notes
// (`say`), and joins and leaves. Shown in the dial pad's gap while an agent is joined,
// and in its own window when popped out. The text can be selected and copied.
Rectangle {
    id: term
    property var lines: []
    // Points; 0 is the system's small font.
    property int fontSize: 0
    // Each line's time in front of it (the pop-out window); otherwise in a tooltip-free
    // compact form.
    property bool showTimes: false
    // A pop-out button in the corner (the docked panel).
    property bool canUndock: false
    signal undockRequested()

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
    function esc(s) {
        return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    }
    function html() {
        let out = []
        for (const l of lines) {
            const t = showTimes ? "<span style='color:#6b737b'>" + stamp(l.t) + "</span> " : ""
            const mark = l.kind === "say" ? "# " : "&gt; "
            const rep = l.repeat > 1 ? "  (x" + l.repeat + ")" : ""
            out.push("<div style='color:" + colorFor(l.kind) + "'>" + t + mark + esc(l.text) + rep + "</div>")
        }
        return out.join("")
    }

    // Select everything and copy it (with times when they're shown).
    function copyAll() {
        let out = []
        for (const l of lines)
            out.push((showTimes ? "[" + stamp(l.t) + "] " : "") + (l.kind === "say" ? "# " : "> ")
                     + l.text + (l.repeat > 1 ? "  (x" + l.repeat + ")" : ""))
        clip.text = out.join("\n") + "\n"
        clip.selectAll()
        clip.copy()
        clip.text = ""
    }
    TextEdit { id: clip; visible: false; textFormat: TextEdit.PlainText }

    // Rebuilt when the lines change, unless the person is selecting text: then the
    // update waits until the selection is gone, so it isn't wiped out under them.
    property bool pending: false
    function refresh() {
        if (edit.selectedText.length > 0) { pending = true; return }
        pending = false
        const follow = flick.atYEnd || flick.contentHeight <= flick.height
        edit.text = html()
        if (follow) Qt.callLater(() => flick.contentY = Math.max(0, flick.contentHeight - flick.height))
    }
    onLinesChanged: refresh()
    onShowTimesChanged: refresh()
    Component.onCompleted: refresh()

    Flickable {
        id: flick
        anchors.fill: parent
        anchors.margins: Units.smallSpacing
        contentWidth: width
        contentHeight: edit.contentHeight
        boundsBehavior: Flickable.StopAtBounds
        QQC2.ScrollBar.vertical: QQC2.ScrollBar { policy: QQC2.ScrollBar.AsNeeded }

        TextEdit {
            id: edit
            width: flick.width - Units.smallSpacing
            readOnly: true
            selectByMouse: true
            persistentSelection: true
            textFormat: TextEdit.RichText
            wrapMode: TextEdit.Wrap
            color: "#e6e6e6"
            selectionColor: "#2f5f8f"
            selectedTextColor: "#ffffff"
            font.family: Theme.fixedWidthFont.family
            font.pointSize: term.fontSize > 0 ? term.fontSize : Theme.smallFont.pointSize
            onSelectedTextChanged: if (selectedText.length === 0 && term.pending) term.refresh()
            Keys.onPressed: e => {
                if (e.matches(StandardKey.Copy)) { copy(); e.accepted = true }
                else if (e.matches(StandardKey.SelectAll)) { selectAll(); e.accepted = true }
            }
        }
        // Right-click: copy what's selected, or everything.
        TapHandler {
            acceptedButtons: Qt.RightButton
            onTapped: menu.popup()
        }
    }

    QQC2.Menu {
        id: menu
        QQC2.MenuItem {
            text: "Copy"
            icon.name: "edit-copy"
            enabled: edit.selectedText.length > 0
            onTriggered: edit.copy()
        }
        QQC2.MenuItem {
            text: "Copy all"
            icon.name: "edit-copy"
            onTriggered: term.copyAll()
        }
        QQC2.MenuItem {
            text: "Open in a window"
            icon.name: "window-new"
            visible: term.canUndock
            height: visible ? implicitHeight : 0
            onTriggered: term.undockRequested()
        }
    }

    QQC2.ToolButton {
        visible: term.canUndock
        anchors.top: parent.top
        anchors.right: parent.right
        anchors.margins: 2
        width: Units.gridUnit * 1.4
        height: width
        icon.name: "window-new"
        icon.color: "#9aa3ab"
        opacity: hovered ? 1 : 0.6
        onClicked: term.undockRequested()
        QQC2.ToolTip.text: "Open the transcript in its own window"
        QQC2.ToolTip.visible: hovered
        QQC2.ToolTip.delay: 600
    }
}
