import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import QtQuick.Dialogs as Dialogs

// Preferences: a modal window with categories on the left and the chosen page on the
// right. Changes collect in a draft and are applied with Save (accounts re-register then,
// not on every keystroke).
QQC2.ApplicationWindow {
    id: win
    required property var phone
    property var devices: ({ outputs: [], inputs: [] })
    property var status: []

    title: "Preferences - MegaSIP v" + phone.appVersion()
    flags: Qt.Dialog
    modality: Qt.ApplicationModal
    width: Units.gridUnit * 46
    height: Units.gridUnit * 38
    minimumWidth: Units.gridUnit * 34
    minimumHeight: Units.gridUnit * 24
    visible: false
    color: Theme.backgroundColor

    property var draft: ({})
    property bool dirty: false
    property int version: 0
    property string saveError: ""
    property int current: 0
    property int selAcc: 0
    property bool showAdvancedAccount: false
    property bool forceClose: false
    signal debugRequested()

    readonly property var iconGlyphs: JSON.parse(phone.accountIconGlyphs())
    readonly property string defaultIconColor: "#1d99f3"
    readonly property var iconColors: [
        { name: "Blue", color: "#1d99f3" },
        { name: "Teal", color: "#16a085" },
        { name: "Green", color: "#27ae60" },
        { name: "Orange", color: "#f67400" },
        { name: "Red", color: "#da4453" },
        { name: "Pink", color: "#e93a9a" },
        { name: "Purple", color: "#9b59b6" },
        { name: "Gray", color: "#7f8c8d" }
    ]
    readonly property var logLevels: ["off", "error", "warn", "info", "debug", "trace"]
    readonly property var logLevelNames: ["Off", "Errors", "Warnings", "Info", "Debug", "Trace"]
    readonly property var pages: [
        { name: "Accounts", icon: "user-identity", component: accountsPage },
        { name: "Audio", icon: "audio-volume-high", component: audioPage },
        { name: "Calls", icon: "call-start", component: callsPage },
        { name: "Availability", icon: "mail-forward", component: availabilityPage },
        { name: "General", icon: "preferences-system", component: generalPage },
        { name: "Network", icon: "network-wired", component: networkPage },
        { name: "Logging", icon: "view-list-details", component: loggingPage },
        // A heading row (not a page) with the agent pages under it.
        { name: "Agents", heading: true },
        { name: "Sessions", icon: "irc-voice", component: agentsPage, sub: true },
        { name: "Speech Recognition", icon: "audio-input-microphone", component: speechPage, sub: true },
        { name: "Text to Speech", icon: "text-speak", component: ttsPage, sub: true },
        { name: "About", icon: "help-about", component: aboutPage }
    ]

    function openPage(i) {
        if (!visible || !dirty) reload()
        current = i === undefined ? current : i
        // A heading opens the first page under it.
        if (pages[current] && pages[current].heading) current++
        phone.refreshDevices()
        show()
        raise()
        requestActivate()
    }
    // What the draft started from, so saving merges with other windows' changes.
    property string base: "{}"
    function reload() {
        base = phone.settingsJson || "{}"
        draft = JSON.parse(base)
        if (!draft.accounts) draft.accounts = []
        const d = draft.accounts.findIndex(a => a.id === draft.defaultAccount)
        if (selAcc < 0 || selAcc >= draft.accounts.length) selAcc = Math.max(0, d)
        dirty = false
        saveError = ""
        version++
    }
    // Another window (or this one's tray toggles) saved: keep an untouched draft current.
    Connections {
        target: win.phone
        function onSettingsJsonChanged() { if (win.visible && !win.dirty) win.reload() }
    }
    function set(key, value) {
        if (draft[key] === value) return
        draft[key] = value
        dirty = true
    }
    function acc() { return draft.accounts && draft.accounts[selAcc] ? draft.accounts[selAcc] : null }
    function setAcc(key, value) {
        const a = acc()
        if (!a || a[key] === value) return
        a[key] = value
        dirty = true
    }
    function save() {
        for (let a of draft.accounts) {
            a.server = (a.server || "").trim()
            a.username = (a.username || "").trim()
        }
        const err = phone.saveSettings(win.base, JSON.stringify(draft))
        if (err) { saveError = err; return false }
        dirty = false
        reload()
        return true
    }
    function statusOf(id) {
        for (let s of status) if (s.id === id) return s
        return null
    }
    function stateColor(s) {
        if (s === "registered") return Theme.positiveTextColor
        if (s === "error") return Theme.negativeTextColor
        if (s === "registering") return Theme.neutralTextColor
        return Theme.disabledTextColor
    }
    function accTitle(a) {
        if (!a) return ""
        if (a.label) return a.label
        if (a.username && a.server) return a.username + "@" + (a.domain || a.server)
        return "New account"
    }
    function devIndex(list, name) {
        const i = list.indexOf(name)
        return i < 0 ? 0 : i + 1
    }

    Connections {
        target: win.phone
        function onSettingsJsonChanged() { if (win.visible && !win.dirty) win.reload() }
    }

    onClosing: close => {
        if (dirty && !forceClose) {
            close.accepted = false
            unsaved.open()
        }
        forceClose = false
    }

    PromptDialog {
        id: unsaved
        title: "Save your changes?"
        subtitle: "You changed some preferences without saving them."
        standardButtons: QQC2.Dialog.Save | QQC2.Dialog.Discard | QQC2.Dialog.Cancel
        onAccepted: if (win.save()) win.close()
        onDiscarded: { win.reload(); win.forceClose = true; win.close(); unsaved.close() }
    }

    Shortcut { sequence: "Escape"; onActivated: win.close() }
    Shortcut { sequences: [StandardKey.Save]; onActivated: win.save() }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        // ------------------------------------------------------------ sidebar
        QQC2.Pane {
            Layout.fillHeight: true
            Layout.preferredWidth: Units.gridUnit * 13
            padding: Units.largeSpacing
            background: Rectangle { color: Theme.backgroundColor }
            contentItem: ListView {
                id: sidebar
                model: win.pages
                currentIndex: win.current
                spacing: 2
                interactive: false
                delegate: QQC2.ItemDelegate {
                    required property var modelData
                    required property int index
                    width: ListView.view.width
                    text: modelData.name
                    icon.name: modelData.icon || ""
                    // Agents is a heading: its pages sit indented under it.
                    leftPadding: (modelData.sub ? Units.gridUnit * 1.5 : 0) + Units.smallSpacing * 2
                    font.weight: modelData.heading ? Font.DemiBold : Font.Normal
                    highlighted: index === win.current
                    onClicked: win.current = modelData.heading ? index + 1 : index
                }
            }
        }
        Separator { Layout.fillHeight: true }

        // ------------------------------------------------------------ content
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0

            QQC2.ScrollView {
                id: scroller
                Layout.fillWidth: true
                Layout.fillHeight: true
                contentWidth: availableWidth
                clip: true

                ColumnLayout {
                    width: scroller.availableWidth
                    spacing: 0
                    Heading {
                        Layout.fillWidth: true
                        Layout.margins: Units.gridUnit
                        Layout.bottomMargin: Units.largeSpacing
                        level: 2
                        text: win.pages[win.current].name
                    }
                    Loader {
                        id: pageLoader
                        Layout.fillWidth: true
                        Layout.leftMargin: Units.gridUnit
                        Layout.rightMargin: Units.gridUnit
                        Layout.bottomMargin: Units.gridUnit
                        // Rebuilt on page change and on reload/revert, so every field shows the draft.
                        property string key: win.current + ":" + win.version
                        sourceComponent: win.pages[win.current].component
                        onKeyChanged: { active = false; active = true }
                    }
                }
            }

            QQC2.ToolBar {
                Layout.fillWidth: true
                position: QQC2.ToolBar.Footer
                contentItem: RowLayout {
                    QQC2.Label {
                        Layout.fillWidth: true
                        text: win.saveError || (win.dirty ? "You have unsaved changes" : "")
                        color: win.saveError ? Theme.negativeTextColor : Theme.textColor
                        elide: Text.ElideRight
                    }
                    QQC2.Button {
                        text: "Revert"
                        icon.name: "edit-undo"
                        enabled: win.dirty
                        onClicked: win.reload()
                    }
                    QQC2.Button {
                        text: "Save"
                        icon.name: "dialog-ok-apply"
                        highlighted: true
                        enabled: win.dirty
                        onClicked: win.save()
                    }
                    QQC2.Button {
                        text: "Close"
                        onClicked: win.close()
                    }
                }
            }
        }
    }

    // ================================================================= Accounts
    Component {
        id: accountsPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "Your accounts"
                description: "Each window has one account active: pick it from the tray or the account button. The default account is the one desktop call links use."
                Repeater {
                    model: win.draft.accounts ? win.draft.accounts.length : 0
                    delegate: QQC2.ItemDelegate {
                        id: accRow
                        required property int index
                        property var a: win.draft.accounts[index]
                        property var st: win.statusOf(a.id)
                        Layout.fillWidth: true
                        highlighted: index === win.selAcc
                        onClicked: { win.selAcc = index; win.version++ }
                        contentItem: RowLayout {
                            Image {
                                visible: !!accRow.a.icon
                                source: accRow.a.icon ? win.phone.accountIcon(accRow.a.icon, accRow.a.iconColor || "", win.accTitle(accRow.a), false) : ""
                                sourceSize.width: Units.iconSizes.smallMedium
                                sourceSize.height: Units.iconSizes.smallMedium
                                Layout.preferredWidth: Units.iconSizes.smallMedium
                                Layout.preferredHeight: Units.iconSizes.smallMedium
                            }
                            Rectangle {
                                implicitWidth: Units.gridUnit * 0.6
                                implicitHeight: implicitWidth
                                radius: width / 2
                                color: win.stateColor(accRow.st ? accRow.st.state : "off")
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 0
                                QQC2.Label { text: win.accTitle(accRow.a); font.weight: Font.DemiBold; elide: Text.ElideRight; Layout.fillWidth: true }
                                QQC2.Label {
                                    Layout.fillWidth: true
                                    text: accRow.st ? accRow.st.text : (accRow.a.enabled === false ? "Disabled" : "Not saved yet")
                                    font: Theme.smallFont
                                    opacity: 0.75
                                    elide: Text.ElideRight
                                }
                            }
                            QQC2.Label {
                                text: "Default"
                                visible: accRow.a.id === win.draft.defaultAccount
                                font: Theme.smallFont
                                color: Theme.positiveTextColor
                            }
                        }
                    }
                }
                QQC2.Button {
                    text: "Add account"
                    icon.name: "list-add"
                    onClicked: {
                        const a = JSON.parse(win.phone.newAccountJson())
                        win.draft.accounts.push(a)
                        if (win.draft.accounts.length === 1) win.draft.defaultAccount = a.id
                        win.selAcc = win.draft.accounts.length - 1
                        win.dirty = true
                        win.version++
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                visible: win.acc() !== null
                spacing: 0

                PrefSection {
                    title: win.accTitle(win.acc())
                    description: "What your provider or PBX gave you."
                    GridLayout {
                        Layout.fillWidth: true
                        columns: width > Units.gridUnit * 24 ? 2 : 1
                        columnSpacing: Units.largeSpacing
                        rowSpacing: Units.largeSpacing
                        PrefField {
                            label: "SIP server"
                            QQC2.TextField {
                                Layout.fillWidth: true
                                placeholderText: "sip.example.com"
                                text: win.acc() ? win.acc().server || "" : ""
                                onTextEdited: win.setAcc("server", text.trim())
                            }
                        }
                        PrefField {
                            label: "Username"
                            QQC2.TextField {
                                Layout.fillWidth: true
                                placeholderText: "1001"
                                text: win.acc() ? win.acc().username || "" : ""
                                onTextEdited: win.setAcc("username", text.trim())
                            }
                        }
                        PrefField {
                            label: "Password"
                            PasswordField {
                                Layout.fillWidth: true
                                text: win.acc() ? win.acc().password || "" : ""
                                onTextEdited: win.setAcc("password", text)
                            }
                        }
                        PrefField {
                            label: "Account display name"
                            hint: "Shown in MegaSIP, e.g. Telnyx - Tim McQueen"
                            QQC2.TextField {
                                Layout.fillWidth: true
                                text: win.acc() ? win.acc().label || "" : ""
                                onTextEdited: win.setAcc("label", text)
                            }
                        }
                        PrefField {
                            label: "Short name"
                            hint: "For the command line: megasip -a " + (win.acc() && win.acc().shortName ? win.acc().shortName : "<short name>")
                                  + ". Letters, digits and - _ . @; made from the display name if left empty."
                            QQC2.TextField {
                                Layout.fillWidth: true
                                placeholderText: "e.g. telnyx-tim"
                                validator: RegularExpressionValidator { regularExpression: /[0-9A-Za-z_.@-]*/ }
                                text: win.acc() ? win.acc().shortName || "" : ""
                                onTextEdited: win.setAcc("shortName", text)
                            }
                        }
                        PrefField {
                            label: "Caller ID name"
                            hint: "Shown to the people you call"
                            QQC2.TextField {
                                Layout.fillWidth: true
                                text: win.acc() ? win.acc().displayName || "" : ""
                                onTextEdited: win.setAcc("displayName", text)
                            }
                        }
                    }
                    QQC2.CheckBox {
                        text: "Enabled"
                        checked: win.acc() ? win.acc().enabled !== false : true
                        onToggled: win.setAcc("enabled", checked)
                    }
                    RowLayout {
                        QQC2.Button {
                            text: win.acc() && win.acc().id === win.draft.defaultAccount ? "Default for calls" : "Make default"
                            icon.name: "favorite"
                            enabled: win.acc() && win.acc().id !== win.draft.defaultAccount
                            onClicked: { win.set("defaultAccount", win.acc().id); win.version++ }
                        }
                        QQC2.Button {
                            text: "Delete account"
                            icon.name: "edit-delete-remove"
                            onClicked: confirmDelete.open()
                        }
                    }
                }

                PrefSection {
                    id: iconSection
                    title: "Icon"
                    description: "Shown in the taskbar and the tray while this account is active, so its window is easy to tell apart from the others."
                    // Kept here rather than read back from the draft, so picking one doesn't
                    // rebuild the page.
                    property string glyph: win.acc() ? win.acc().icon || "" : ""
                    property string tint: win.acc() && win.acc().iconColor ? win.acc().iconColor : win.defaultIconColor
                    function pick(g, c) {
                        glyph = g
                        tint = c
                        win.setAcc("icon", g)
                        win.setAcc("iconColor", g ? c : "")
                    }

                    Flow {
                        Layout.fillWidth: true
                        spacing: Units.smallSpacing
                        QQC2.ToolButton {
                            checkable: true
                            checked: iconSection.glyph === ""
                            display: QQC2.AbstractButton.TextBesideIcon
                            text: "MegaSIP's own"
                            icon.name: "org.megasip.MegaSIP"
                            icon.width: Units.iconSizes.medium
                            icon.height: Units.iconSizes.medium
                            onClicked: iconSection.pick("", iconSection.tint)
                            QQC2.ToolTip.text: "No icon of its own: shown like any other MegaSIP window"
                            QQC2.ToolTip.visible: hovered
                            QQC2.ToolTip.delay: Units.toolTipDelay
                        }
                        Repeater {
                            model: win.iconGlyphs
                            delegate: QQC2.ToolButton {
                                required property var modelData
                                checkable: true
                                checked: iconSection.glyph === modelData.key
                                display: QQC2.AbstractButton.IconOnly
                                text: modelData.name
                                icon.source: win.phone.accountIcon(modelData.key, iconSection.tint, win.accTitle(win.acc()), false)
                                icon.color: "transparent"
                                icon.width: Units.iconSizes.medium
                                icon.height: Units.iconSizes.medium
                                onClicked: iconSection.pick(modelData.key, iconSection.tint)
                                QQC2.ToolTip.text: modelData.name
                                QQC2.ToolTip.visible: hovered
                                QQC2.ToolTip.delay: Units.toolTipDelay
                            }
                        }
                    }
                    PrefField {
                        label: "Color"
                        Repeater {
                            model: win.iconColors
                            delegate: QQC2.AbstractButton {
                                id: swatch
                                required property var modelData
                                implicitWidth: Units.iconSizes.medium
                                implicitHeight: implicitWidth
                                text: modelData.name
                                Accessible.name: modelData.name
                                onClicked: iconSection.pick(iconSection.glyph || "phone", modelData.color)
                                QQC2.ToolTip.text: modelData.name
                                QQC2.ToolTip.visible: hovered
                                QQC2.ToolTip.delay: Units.toolTipDelay
                                contentItem: Item {}
                                background: Rectangle {
                                    radius: width / 2
                                    color: swatch.modelData.color
                                    border.width: iconSection.tint.toLowerCase() === swatch.modelData.color ? 3 : 1
                                    border.color: iconSection.tint.toLowerCase() === swatch.modelData.color
                                                  ? Theme.highlightColor : Qt.rgba(0, 0, 0, 0.25)
                                }
                            }
                        }
                        QQC2.Button {
                            text: "Custom…"
                            icon.name: "color-picker"
                            onClicked: {
                                colorDialog.selectedColor = iconSection.tint
                                colorDialog.open()
                            }
                        }
                        Dialogs.ColorDialog {
                            id: colorDialog
                            title: "Icon color"
                            onAccepted: {
                                const c = selectedColor
                                const hex = v => Math.round(v * 255).toString(16).padStart(2, "0")
                                iconSection.pick(iconSection.glyph || "phone", "#" + hex(c.r) + hex(c.g) + hex(c.b))
                            }
                        }
                    }
                    QQC2.Label {
                        Layout.fillWidth: true
                        text: "A color on its own picks the phone icon. The taskbar and tray change when you save; a window with this account active closes and reopens for a moment to pick it up."
                        wrapMode: Text.WordWrap
                        font: Theme.smallFont
                        opacity: 0.7
                    }
                }

                PrefSection {
                    title: "Advanced"
                    description: "Only if your provider asks for it."
                    last: true
                    QQC2.Button {
                        text: win.showAdvancedAccount ? "Hide advanced settings" : "Show advanced settings"
                        icon.name: win.showAdvancedAccount ? "go-up" : "go-down"
                        flat: true
                        onClicked: win.showAdvancedAccount = !win.showAdvancedAccount
                    }
                    GridLayout {
                        Layout.fillWidth: true
                        visible: win.showAdvancedAccount
                        columns: width > Units.gridUnit * 24 ? 2 : 1
                        columnSpacing: Units.largeSpacing
                        rowSpacing: Units.largeSpacing
                        PrefField {
                            label: "Domain"
                            hint: "Leave empty to use the server"
                            QQC2.TextField { Layout.fillWidth: true; text: win.acc() ? win.acc().domain || "" : ""; onTextEdited: win.setAcc("domain", text.trim()) }
                        }
                        PrefField {
                            label: "Login (auth ID)"
                            hint: "Leave empty to use the username"
                            QQC2.TextField { Layout.fillWidth: true; text: win.acc() ? win.acc().authId || "" : ""; onTextEdited: win.setAcc("authId", text.trim()) }
                        }
                        PrefField {
                            label: "Outbound proxy"
                            QQC2.TextField { Layout.fillWidth: true; placeholderText: "None"; text: win.acc() ? win.acc().proxy || "" : ""; onTextEdited: win.setAcc("proxy", text.trim()) }
                        }
                        PrefField {
                            label: "Public address"
                            hint: "Leave empty to detect it"
                            QQC2.TextField { Layout.fillWidth: true; text: win.acc() ? win.acc().publicAddr || "" : ""; onTextEdited: win.setAcc("publicAddr", text.trim()) }
                        }
                        PrefField {
                            label: "Transport"
                            QQC2.ComboBox { wheelEnabled: false;
                                Layout.fillWidth: true
                                model: ["Auto (DNS)", "UDP", "TCP", "TLS"]
                                currentIndex: Math.max(0, ["auto", "udp", "tcp", "tls"].indexOf(win.acc() ? win.acc().transport || "auto" : "auto"))
                                onActivated: i => win.setAcc("transport", ["auto", "udp", "tcp", "tls"][i])
                            }
                        }
                        PrefField {
                            label: "Media encryption (SRTP)"
                            QQC2.ComboBox { wheelEnabled: false;
                                Layout.fillWidth: true
                                model: ["Off", "Optional", "Mandatory"]
                                currentIndex: Math.max(0, ["off", "optional", "mandatory"].indexOf(win.acc() ? win.acc().srtp || "off" : "off"))
                                onActivated: i => win.setAcc("srtp", ["off", "optional", "mandatory"][i])
                            }
                        }
                        PrefField {
                            label: "Register every"
                            QQC2.SpinBox { wheelEnabled: false; from: 30; to: 86400; editable: true; value: win.acc() ? win.acc().registerRefresh || 300 : 300; onValueModified: win.setAcc("registerRefresh", value) }
                            QQC2.Label { text: "seconds" }
                        }
                        PrefField {
                            label: "Keep-alive every"
                            hint: "0 turns it off"
                            QQC2.SpinBox { wheelEnabled: false; from: 0; to: 3600; editable: true; value: win.acc() ? (win.acc().keepAlive ?? 15) : 15; onValueModified: win.setAcc("keepAlive", value) }
                            QQC2.Label { text: "seconds" }
                        }
                        PrefField {
                            label: "Voicemail number"
                            QQC2.TextField { Layout.fillWidth: true; text: win.acc() ? win.acc().voicemailNumber || "" : ""; onTextEdited: win.setAcc("voicemailNumber", text.trim()) }
                        }
                        PrefField {
                            label: "Dialing prefix"
                            hint: "Added in front of numbers you dial"
                            QQC2.TextField { Layout.fillWidth: true; text: win.acc() ? win.acc().dialingPrefix || "" : ""; onTextEdited: win.setAcc("dialingPrefix", text.trim()) }
                        }
                    }
                    ColumnLayout {
                        Layout.fillWidth: true
                        visible: win.showAdvancedAccount
                        spacing: Units.smallSpacing
                        PrefField {
                            label: "TLS CA certificate (PEM)"
                            hint: "Optional PEM file of extra root CA certificate(s) for SIP over TLS. Leave empty to use the Network setting."
                            QQC2.TextField {
                                Layout.fillWidth: true
                                placeholderText: "Network default"
                                text: win.acc() ? win.acc().tlsCa || "" : ""
                                onTextEdited: win.setAcc("tlsCa", text.trim())
                            }
                            QQC2.Button {
                                text: "Choose…"
                                icon.name: "folder-open"
                                onClicked: accTlsCaDialog.open()
                            }
                            QQC2.Button {
                                icon.name: "edit-undo"
                                enabled: !!(win.acc() && win.acc().tlsCa)
                                onClicked: { win.setAcc("tlsCa", ""); win.version++ }
                                QQC2.ToolTip.text: "Use the Network default"
                                QQC2.ToolTip.visible: hovered
                            }
                        }
                        QQC2.CheckBox {
                            text: "Trust only the custom TLS CA certificate"
                            checked: win.acc() ? !!win.acc().tlsCaOnly : false
                            onToggled: win.setAcc("tlsCaOnly", checked)
                        }
                        Dialogs.FileDialog {
                            id: accTlsCaDialog
                            title: "Choose a TLS CA certificate"
                            nameFilters: ["Certificates (*.pem *.crt *.cer)", "All files (*)"]
                            onAccepted: {
                                win.setAcc("tlsCa", decodeURIComponent(selectedFile.toString().replace(/^file:\/\/\/?(?=[A-Za-z]:)|^file:\/\//, "")))
                                win.version++
                            }
                        }
                        QQC2.CheckBox {
                            text: "Hide my caller ID"
                            checked: win.acc() ? !!win.acc().hideCid : false
                            onToggled: win.setAcc("hideCid", checked)
                        }
                        QQC2.CheckBox {
                            text: "Re-register with the address the server sees (NAT)"
                            checked: win.acc() ? win.acc().allowRewrite !== false : true
                            onToggled: win.setAcc("allowRewrite", checked)
                        }
                        QQC2.CheckBox {
                            text: "Enable SIP Outbound (RFC 5626; TCP and TLS only)"
                            checked: win.acc() ? !!win.acc().outbound : false
                            onToggled: { win.setAcc("outbound", checked); win.version++ }
                        }
                        QQC2.CheckBox {
                            text: "Advertise Path support (RFC 3327)"
                            checked: win.acc() ? (!!win.acc().path || !!win.acc().outbound) : false
                            enabled: !(win.acc() && win.acc().outbound)
                            onToggled: win.setAcc("path", checked)
                        }
                        PrefField {
                            label: "Outbound proxies"
                            hint: "Used only with SIP Outbound. Comma-separated proxy URIs, one flow each (e.g. sips:p1.example.com:5061, sips:p2.example.com:5061). Leave empty to use Outbound proxy above."
                            QQC2.TextField {
                                Layout.fillWidth: true
                                placeholderText: "Use Outbound proxy above"
                                text: win.acc() && win.acc().outboundProxies ? win.acc().outboundProxies.join(", ") : ""
                                onTextEdited: win.setAcc("outboundProxies", text.split(",").map(s => s.trim()).filter(s => s.length > 0))
                            }
                        }
                        PrefField {
                            label: "Instance ID (+sip.instance)"
                            hint: "Persistent URN (e.g. urn:uuid:...). Auto-generated when Outbound is saved."
                            QQC2.TextField {
                                Layout.fillWidth: true
                                placeholderText: "Auto-generated when Outbound is enabled"
                                text: win.acc() ? win.acc().instanceId || "" : ""
                                onTextEdited: win.setAcc("instanceId", text.trim())
                            }
                        }
                    }
                }
            }

            Placeholder {
                Layout.fillWidth: true
                Layout.topMargin: Units.gridUnit
                visible: !win.draft.accounts || win.draft.accounts.length === 0
                icon.name: "user-identity"
                text: "No accounts yet"
                explanation: "Add the SIP account your provider or PBX gave you."
            }

            PromptDialog {
                id: confirmDelete
                title: "Delete " + win.accTitle(win.acc()) + "?"
                subtitle: "It's removed when you save."
                standardButtons: QQC2.Dialog.Ok | QQC2.Dialog.Cancel
                onAccepted: {
                    win.draft.accounts.splice(win.selAcc, 1)
                    win.selAcc = Math.max(0, win.selAcc - 1)
                    win.dirty = true
                    win.version++
                }
            }
        }
    }

    // ================================================================= Audio
    Component {
        id: audioPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "Devices"
                description: "Where you hear calls, where your voice comes from, and where incoming calls ring."
                GridLayout {
                    Layout.fillWidth: true
                    columns: 2
                    columnSpacing: Units.largeSpacing
                    QQC2.Label { text: "Speaker" }
                    QQC2.ComboBox { wheelEnabled: false;
                        Layout.fillWidth: true
                        model: ["System default"].concat(win.devices.outputs)
                        currentIndex: win.devIndex(win.devices.outputs, win.draft.speakerDevice || "")
                        onActivated: i => win.set("speakerDevice", i === 0 ? "" : win.devices.outputs[i - 1])
                    }
                    QQC2.Label { text: "Microphone" }
                    QQC2.ComboBox { wheelEnabled: false;
                        Layout.fillWidth: true
                        enabled: win.phone.sourceLabel === ""
                        model: ["System default"].concat(win.devices.inputs)
                        currentIndex: win.devIndex(win.devices.inputs, win.draft.microphoneDevice || "")
                        onActivated: i => win.set("microphoneDevice", i === 0 ? "" : win.devices.inputs[i - 1])
                    }
                    Item { visible: win.phone.sourceLabel !== ""; Layout.preferredHeight: 1 }
                    QQC2.Label {
                        visible: win.phone.sourceLabel !== ""
                        Layout.fillWidth: true
                        text: "Using " + win.phone.sourceLabel + " from the command line"
                        font: Theme.smallFont
                        color: Theme.neutralTextColor
                        wrapMode: Text.Wrap
                    }
                    QQC2.Label { text: "Ring on" }
                    QQC2.ComboBox { wheelEnabled: false;
                        Layout.fillWidth: true
                        model: ["System default"].concat(win.devices.outputs)
                        currentIndex: win.devIndex(win.devices.outputs, win.draft.ringDevice || "")
                        onActivated: i => win.set("ringDevice", i === 0 ? "" : win.devices.outputs[i - 1])
                    }
                }
            }
            PrefSection {
                title: "Ringtone"
                description: "Plays on the ring device. Defaults to Plasma's incoming call sound."
                RowLayout {
                    Layout.fillWidth: true
                    QQC2.TextField {
                        Layout.fillWidth: true
                        readOnly: true
                        text: win.draft.ringtone || "Plasma default"
                    }
                    QQC2.Button { text: "Choose…"; icon.name: "folder-open"; onClicked: ringtoneDialog.open() }
                    QQC2.Button {
                        icon.name: "edit-undo"
                        enabled: !!win.draft.ringtone
                        onClicked: { win.set("ringtone", ""); win.version++ }
                        QQC2.ToolTip.text: "Use the default"
                        QQC2.ToolTip.visible: hovered
                    }
                }
                RowLayout {
                    QQC2.Label { text: "Volume" }
                    QQC2.Slider { wheelEnabled: false;
                        Layout.preferredWidth: Units.gridUnit * 12
                        from: 0; to: 100; stepSize: 5
                        value: win.draft.ringVolume ?? 100
                        onMoved: win.set("ringVolume", Math.round(value))
                    }
                    QQC2.Label { text: Math.round(win.draft.ringVolume ?? 100) + "%"; opacity: 0.7 }
                }
                Dialogs.FileDialog {
                    id: ringtoneDialog
                    title: "Choose a ringtone"
                    nameFilters: ["Sounds (*.wav *.ogg *.oga)", "All files (*)"]
                    currentFolder: "file:///usr/share/sounds"
                    onAccepted: {
                        win.set("ringtone", decodeURIComponent(selectedFile.toString().replace("file://", "")))
                        win.version++
                    }
                }
            }
            PrefSection {
                title: "Voice processing"
                QQC2.CheckBox {
                    text: "Echo cancellation and noise suppression"
                    checked: win.draft.echoCancellation ?? true
                    onToggled: win.set("echoCancellation", checked)
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: Units.gridUnit * 1.5
                    text: "Turn off with a headset if your voice sounds clipped to the other side."
                    wrapMode: Text.WordWrap
                    font: Theme.smallFont
                    opacity: 0.7
                }
                QQC2.CheckBox {
                    text: "Play keypad tones"
                    checked: win.draft.localDtmf ?? true
                    onToggled: win.set("localDtmf", checked)
                }
            }
            PrefSection {
                title: "Codecs"
                description: "Ticked codecs are offered in this order. Opus and G.722 sound best when the other side supports them."
                last: true
                CodecList {
                    Layout.fillWidth: true
                    enabledCodecs: win.draft.codecs || []
                    onCodecsChanged: list => win.set("codecs", list)
                }
            }
        }
    }

    // ================================================================= Calls
    Component {
        id: callsPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "Auto answer"
                description: "Pick up incoming calls without touching anything."
                RowLayout {
                    QQC2.ComboBox { wheelEnabled: false;
                        id: aa
                        Layout.preferredWidth: Units.gridUnit * 14
                        textRole: "t"
                        model: [{ t: "Off", v: "off" }, { t: "All calls", v: "all" }, { t: "When the server asks (intercom)", v: "header" }]
                        currentIndex: Math.max(0, ["off", "all", "header"].indexOf(win.draft.autoAnswer || "off"))
                        onActivated: i => win.set("autoAnswer", ["off", "all", "header"][i])
                    }
                    QQC2.Label { text: "after"; visible: aa.currentIndex > 0 }
                    QQC2.SpinBox { wheelEnabled: false;
                        visible: aa.currentIndex > 0
                        from: 0; to: 60; editable: true
                        value: win.draft.autoAnswerDelay || 0
                        onValueModified: win.set("autoAnswerDelay", value)
                    }
                    QQC2.Label { text: "seconds"; visible: aa.currentIndex > 0 }
                }
            }
            PrefSection {
                title: "Several calls"
                QQC2.CheckBox {
                    text: "Call waiting: ring for a second call while I'm on one"
                    checked: win.draft.callWaiting ?? true
                    onToggled: win.set("callWaiting", checked)
                }
                QQC2.CheckBox {
                    text: "Single call mode: a new call ends the current one"
                    checked: !!win.draft.singleCallMode
                    onToggled: win.set("singleCallMode", checked)
                }
            }
            PrefSection {
                title: "Keypad (DTMF)"
                description: "How key presses reach the other side during a call. Auto works with almost every system."
                QQC2.ComboBox { wheelEnabled: false;
                    Layout.preferredWidth: Units.gridUnit * 14
                    model: ["Auto", "RFC 2833", "SIP INFO", "In-band audio"]
                    currentIndex: Math.max(0, ["auto", "rfc2833", "info", "inband"].indexOf(win.draft.dtmfMethod || "auto"))
                    onActivated: i => win.set("dtmfMethod", ["auto", "rfc2833", "info", "inband"][i])
                }
            }
            PrefSection {
                title: "Call length limit"
                description: "Ends a call once it has been connected for this long, counted from when the other side answers. Has nothing to do with what happens after a call ends."
                last: true
                QQC2.CheckBox {
                    id: limitOn
                    text: "Limit how long a call can last"
                    checked: (win.draft.autoHangupSecs || 0) > 0
                    onToggled: win.set("autoHangupSecs", checked ? Math.max(60, limitMinutes.value * 60) : 0)
                }
                RowLayout {
                    enabled: limitOn.checked
                    Layout.leftMargin: Units.gridUnit * 1.5
                    QQC2.Label { text: "End calls" }
                    QQC2.SpinBox { wheelEnabled: false;
                        id: limitMinutes
                        from: 1; to: 1440; editable: true
                        value: Math.max(1, Math.round((win.draft.autoHangupSecs || 3600) / 60))
                        onValueModified: win.set("autoHangupSecs", value * 60)
                    }
                    QQC2.Label { text: "minutes after they're answered" }
                }
            }
        }
    }

    // ================================================================= Availability
    Component {
        id: availabilityPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "Do not disturb"
                description: "Incoming calls are turned away as busy. Also in the status bar and the tray menu."
                QQC2.CheckBox {
                    text: "Do not disturb"
                    checked: !!win.draft.dnd
                    onToggled: win.set("dnd", checked)
                }
            }
            PrefSection {
                title: "Call forwarding"
                description: "Send incoming calls to another number."
                RowLayout {
                    Layout.fillWidth: true
                    QQC2.ComboBox { wheelEnabled: false;
                        id: fwd
                        Layout.preferredWidth: Units.gridUnit * 11
                        model: ["Off", "Always", "When busy", "When not answered"]
                        currentIndex: Math.max(0, ["off", "always", "busy", "noanswer"].indexOf(win.draft.forwarding || "off"))
                        onActivated: i => win.set("forwarding", ["off", "always", "busy", "noanswer"][i])
                    }
                    QQC2.Label { text: "to"; visible: fwd.currentIndex > 0 }
                    QQC2.TextField {
                        Layout.fillWidth: true
                        visible: fwd.currentIndex > 0
                        placeholderText: "Number"
                        text: win.draft.forwardingNumber || ""
                        onTextEdited: win.set("forwardingNumber", text.trim())
                    }
                }
                RowLayout {
                    visible: fwd.currentIndex === 3
                    QQC2.Label { text: "after" }
                    QQC2.SpinBox { wheelEnabled: false;
                        from: 1; to: 120; editable: true
                        value: win.draft.forwardingDelay || 20
                        onValueModified: win.set("forwardingDelay", value)
                    }
                    QQC2.Label { text: "seconds of ringing" }
                }
            }
            PrefSection {
                title: "Deny incoming calls"
                description: "Turn calls away before they ring."
                last: true
                QQC2.ComboBox { wheelEnabled: false;
                    Layout.preferredWidth: Units.gridUnit * 14
                    model: ["No", "From other domains", "All calls"]
                    currentIndex: Math.max(0, ["", "otherdomain", "all"].indexOf(win.draft.denyIncoming || ""))
                    onActivated: i => win.set("denyIncoming", ["", "otherdomain", "all"][i])
                }
            }
        }
    }

    // ================================================================= General
    Component {
        id: generalPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "Startup"
                QQC2.CheckBox {
                    text: "Start MegaSIP when I log in"
                    checked: win.phone.autostartEnabled()
                    onToggled: win.phone.setAutostart(checked)
                }
                QQC2.CheckBox {
                    text: "Start in the system tray"
                    checked: !!win.draft.startMinimized
                    onToggled: win.set("startMinimized", checked)
                }
            }
            PrefSection {
                title: "Window"
                last: true
                QQC2.CheckBox {
                    text: "Bring the window to the front on an incoming call"
                    checked: win.draft.bringToFront ?? true
                    onToggled: win.set("bringToFront", checked)
                }
                QQC2.CheckBox {
                    text: "Keep the window on top"
                    checked: !!win.draft.alwaysOnTop
                    onToggled: win.set("alwaysOnTop", checked)
                }
            }
        }
    }

    // ================================================================= Network
    Component {
        id: networkPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "Ports"
                description: "The defaults work for almost everyone. Change them if a firewall needs fixed ports."
                RowLayout {
                    QQC2.Label { text: "SIP port" }
                    QQC2.SpinBox { wheelEnabled: false;
                        from: 0; to: 65535; editable: true
                        textFromValue: (v, l) => v === 0 ? "Any" : String(v)
                        valueFromText: (t, l) => t === "Any" ? 0 : parseInt(t) || 0
                        value: win.draft.sourcePort || 0
                        onValueModified: win.set("sourcePort", value)
                    }
                }
                RowLayout {
                    QQC2.Label { text: "Media (RTP) ports" }
                    QQC2.SpinBox { wheelEnabled: false;
                        from: 1024; to: 65000; editable: true
                        textFromValue: (v, l) => String(v)
                        value: win.draft.rtpPortMin || 10000
                        onValueModified: win.set("rtpPortMin", value)
                    }
                    QQC2.Label { text: "to" }
                    QQC2.SpinBox { wheelEnabled: false;
                        from: 1026; to: 65535; editable: true
                        textFromValue: (v, l) => String(v)
                        value: win.draft.rtpPortMax || 20000
                        onValueModified: win.set("rtpPortMax", value)
                    }
                }
            }
            PrefSection {
                title: "NAT"
                description: "Helps when you're behind a home router and the other side can't hear you."
                PrefField {
                    label: "STUN server"
                    QQC2.TextField {
                        Layout.preferredWidth: Units.gridUnit * 18
                        placeholderText: "stun.example.com:3478"
                        text: win.draft.stun || ""
                        onTextEdited: win.set("stun", text.trim())
                    }
                }
                QQC2.CheckBox {
                    text: "Use rport (RFC 3581)"
                    checked: win.draft.rport ?? true
                    onToggled: win.set("rport", checked)
                }
            }
            PrefSection {
                title: "Protocol"
                QQC2.CheckBox {
                    text: "Look up servers with DNS SRV"
                    checked: win.draft.dnsSrv ?? true
                    onToggled: win.set("dnsSrv", checked)
                }
                PrefField {
                    label: "User agent"
                    hint: "Some providers want a specific one. Leave empty for MegaSIP's."
                    QQC2.TextField {
                        Layout.preferredWidth: Units.gridUnit * 18
                        placeholderText: "MegaSIP/0.3.0"
                        text: win.draft.userAgent || ""
                        onTextEdited: win.set("userAgent", text)
                    }
                }
            }
            PrefSection {
                title: "TLS"
                description: "Extra root CA certificate(s) in PEM format for SIP over TLS. Leave empty to use only the built-in public CAs."
                last: true
                PrefField {
                    label: "CA certificate (PEM)"
                    QQC2.TextField {
                        Layout.fillWidth: true
                        placeholderText: "Built-in public CAs"
                        text: win.draft.tlsCa || ""
                        onTextEdited: win.set("tlsCa", text.trim())
                    }
                    QQC2.Button {
                        text: "Choose…"
                        icon.name: "folder-open"
                        onClicked: globalTlsCaDialog.open()
                    }
                    QQC2.Button {
                        icon.name: "edit-undo"
                        enabled: !!(win.draft.tlsCa)
                        onClicked: { win.set("tlsCa", ""); win.version++ }
                        QQC2.ToolTip.text: "Clear custom CA certificate"
                        QQC2.ToolTip.visible: hovered
                    }
                }
                QQC2.CheckBox {
                    text: "Trust only the custom TLS CA certificate"
                    checked: !!win.draft.tlsCaOnly
                    onToggled: win.set("tlsCaOnly", checked)
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: Units.gridUnit * 1.5
                    text: "Excludes the built-in public CAs. Requires a custom CA certificate path here or on the account."
                    wrapMode: Text.WordWrap
                    font: Theme.smallFont
                    opacity: 0.7
                }
                Dialogs.FileDialog {
                    id: globalTlsCaDialog
                    title: "Choose a TLS CA certificate"
                    nameFilters: ["Certificates (*.pem *.crt *.cer)", "All files (*)"]
                    onAccepted: {
                        win.set("tlsCa", decodeURIComponent(selectedFile.toString().replace(/^file:\/\/\/?(?=[A-Za-z]:)|^file:\/\//, "")))
                        win.version++
                    }
                }
            }
        }
    }

    // ================================================================= Logging
    Component {
        id: loggingPage
        ColumnLayout {
            spacing: 0
            PrefSection {
                title: "What to log"
                description: "SIP and audio are logged separately so one doesn't drown out the other."
                GridLayout {
                    columns: 3
                    columnSpacing: Units.largeSpacing
                    QQC2.Label { text: "SIP and calls" }
                    QQC2.ComboBox { wheelEnabled: false;
                        Layout.preferredWidth: Units.gridUnit * 9
                        model: win.logLevelNames
                        currentIndex: Math.max(0, win.logLevels.indexOf(win.draft.logSipLevel || "info"))
                        onActivated: i => win.set("logSipLevel", win.logLevels[i])
                    }
                    QQC2.Label { text: "Debug shows every SIP message"; opacity: 0.7; font: Theme.smallFont }
                    QQC2.Label { text: "Audio" }
                    QQC2.ComboBox { wheelEnabled: false;
                        Layout.preferredWidth: Units.gridUnit * 9
                        model: win.logLevelNames
                        currentIndex: Math.max(0, win.logLevels.indexOf(win.draft.logAudioLevel || "warn"))
                        onActivated: i => win.set("logAudioLevel", win.logLevels[i])
                    }
                    QQC2.Label { text: "PulseAudio, devices, echo cancellation"; opacity: 0.7; font: Theme.smallFont }
                }
            }
            PrefSection {
                title: "Log files"
                description: "sip.log and audio.log, kept in one folder. Each starts over after 20 MB, keeping the previous one."
                QQC2.CheckBox {
                    text: "Write log files"
                    checked: !!win.draft.logToFiles
                    onToggled: win.set("logToFiles", checked)
                }
                QQC2.Button {
                    text: "Open debug window"
                    icon.name: "debug-run"
                    onClicked: win.debugRequested()
                }
                QQC2.Button {
                    text: "Open log folder"
                    icon.name: "folder-open"
                    onClicked: Qt.openUrlExternally("file://" + win.phone.logFolder())
                }
            }
            PrefSection {
                title: "Venator"
                description: "Send both logs to the Venator log viewer, where you can filter by target (megasip::engine, pulseaudio, …). Start Venator first; MegaSIP reconnects every few seconds."
                last: true
                QQC2.CheckBox {
                    text: "Send logs to Venator"
                    checked: !!win.draft.logToVenator
                    onToggled: win.set("logToVenator", checked)
                }
                PrefField {
                    label: "Venator address"
                    QQC2.TextField {
                        Layout.preferredWidth: Units.gridUnit * 14
                        placeholderText: "127.0.0.1:8362"
                        text: win.draft.venatorHost || ""
                        onTextEdited: win.set("venatorHost", text.trim())
                    }
                }
            }
        }
    }

    // ================================================================= Agents
    Component {
        id: agentsPage
        ColumnLayout {
            id: agents
            spacing: 0

            PrefSection {
                title: "When an agent joins"
                description: "An agent connected over MCP can drive this window's phone. These apply to every agent session."
                last: true
                QQC2.CheckBox {
                    text: "Mute the microphone when an agent joins"
                    checked: win.draft.agentMuteOnJoin ?? true
                    onToggled: win.set("agentMuteOnJoin", checked)
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: Units.gridUnit * 1.5
                    text: "So your room doesn't go out on the agent's calls. You or the agent can unmute it. Test sources the agent sends still go out while muted."
                    wrapMode: Text.WordWrap
                    font: Theme.smallFont
                    opacity: 0.7
                }
                QQC2.CheckBox {
                    id: agentSoundsBox
                    text: "Play a sound when an agent joins or leaves"
                    checked: win.draft.agentSounds ?? true
                    onToggled: win.set("agentSounds", checked)
                }
                Repeater {
                    model: [{ key: "agentJoinSound", label: "Joins", joined: true },
                            { key: "agentLeaveSound", label: "Leaves", joined: false }]
                    delegate: RowLayout {
                        id: soundRow
                        required property var modelData
                        Layout.fillWidth: true
                        Layout.leftMargin: Units.gridUnit * 1.5
                        enabled: agentSoundsBox.checked
                        // The draft is a plain object: re-read it when the page's version moves.
                        readonly property string path: (win.version, win.draft[modelData.key] || "")
                        QQC2.Label { text: soundRow.modelData.label; Layout.preferredWidth: Units.gridUnit * 3 }
                        QQC2.TextField {
                            Layout.fillWidth: true
                            readOnly: true
                            text: soundRow.path || "Built-in chime"
                        }
                        QQC2.Button {
                            icon.name: "media-playback-start"
                            onClicked: win.phone.previewAgentSound(soundRow.path, soundRow.modelData.joined)
                            QQC2.ToolTip.text: "Play it"
                            QQC2.ToolTip.visible: hovered
                        }
                        QQC2.Button {
                            text: "Choose…"
                            icon.name: "folder-open"
                            onClicked: { agentSoundDialog.key = soundRow.modelData.key; agentSoundDialog.open() }
                        }
                        QQC2.Button {
                            icon.name: "edit-undo"
                            enabled: soundRow.path.length > 0
                            onClicked: { win.set(soundRow.modelData.key, ""); win.version++ }
                            QQC2.ToolTip.text: "Use the built-in chime"
                            QQC2.ToolTip.visible: hovered
                        }
                    }
                }
                PrefField {
                    label: "Transcript font size"
                    hint: "The agent's transcript in the dial pad and in its own window (which also changes it with Ctrl+plus and Ctrl+minus)."
                    QQC2.SpinBox {
                        from: 0; to: 48
                        value: win.draft.agentLogFontSize || 0
                        textFromValue: v => v === 0 ? "Default" : v + " pt"
                        valueFromText: t => t.toLowerCase().startsWith("d") ? 0 : parseInt(t)
                        onValueModified: win.set("agentLogFontSize", value > 0 && value < 6 ? 6 : value)
                    }
                }
                Dialogs.FileDialog {
                    id: agentSoundDialog
                    property string key: ""
                    title: "Choose a sound"
                    nameFilters: ["Sounds (*.wav *.ogg *.oga *.mp3)", "All files (*)"]
                    onAccepted: {
                        win.set(key, decodeURIComponent(selectedFile.toString().replace(/^file:\/\/\/?(?=[A-Za-z]:)|^file:\/\//, "")))
                        win.version++
                    }
                }
            }
        }
    }

    // ================================================================= Speech Recognition
    Component {
        id: speechPage
        ColumnLayout {
            id: agents
            spacing: 0
            readonly property string model: (win.version, win.draft.speechModel || "base.en")
            readonly property string engine: (win.version, win.draft.speechEngine || "whisper")
            readonly property var defaults: ({ whisper: "base.en", parakeet: "parakeet-tdt-v2" })
            property var info: ({ models: [], status: {} })
            // ONNX Runtime's state (Parakeet runs on it), from the Text to Speech page's query.
            property var rt: ({ runtime: null, runtimeStatus: {} })
            function refresh() {
                info = JSON.parse(win.phone.speechModels(model))
                if (engine === "parakeet") rt = JSON.parse(win.phone.ttsInfo(win.draft.onnxRuntime || ""))
            }
            onEngineChanged: refresh()
            onModelChanged: refresh()
            Component.onCompleted: refresh()
            // Downloads and model loading move on their own; follow them while the page shows.
            Timer {
                interval: 500
                repeat: true
                running: win.visible
                onTriggered: agents.refresh()
            }
            function mib(bytes) { return (bytes / 1048576).toFixed(0) }
            function selected() {
                for (let m of info.models) if (m.id === model) return m
                return null
            }
            property string actionError: ""

            PrefSection {
                title: "Engine"
                description: "Lets an AI agent connected over MCP hear what the other side of a call says, for testing IVRs and auto attendants (the gather_speech and assert_prompt tools). It runs on this computer; no audio leaves it. Parakeet (NVIDIA) hears phone calls far more accurately than Whisper's small models and is about as fast, but needs about 800 MB of memory and ONNX Runtime."
                PrefField {
                    label: "Engine"
                    QQC2.ComboBox { wheelEnabled: false
                        Layout.preferredWidth: Units.gridUnit * 18
                        textRole: "t"
                        model: [{ t: "Whisper (whisper.cpp)", v: "whisper" },
                                { t: "Parakeet (NVIDIA, on ONNX Runtime)", v: "parakeet" }]
                        currentIndex: Math.max(0, ["whisper", "parakeet"].indexOf(agents.engine))
                        onActivated: i => {
                            const e = model[i].v
                            win.set("speechEngine", e)
                            // The model has to be one of the engine's.
                            const sel = agents.selected()
                            if (!sel || sel.engine !== e) win.set("speechModel", agents.defaults[e])
                            win.version++
                        }
                    }
                }
            }
            PrefSection {
                title: "Model"
                description: "Bigger models hear more accurately but take longer after each prompt. Models aren't part of MegaSIP: download the one you pick here. English-only models are more accurate for English than the multilingual ones of the same size."
                Repeater {
                    // The chosen engine's models (voice models are on the Text to Speech page).
                    model: agents.info.models.filter(m => !m.synthesizer && m.engine === agents.engine)
                    delegate: RowLayout {
                        id: row
                        required property var modelData
                        readonly property var dl: modelData.download
                        readonly property bool busy: !!dl && (dl.state === "downloading" || dl.state === "verifying")
                        Layout.fillWidth: true
                        spacing: Units.largeSpacing
                        QQC2.RadioButton {
                            checked: agents.model === row.modelData.id
                            onToggled: if (checked) { win.set("speechModel", row.modelData.id); win.version++ }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: row.modelData.id + (row.modelData.id === agents.defaults[agents.engine] ? " (default)" : "")
                                      + "  ·  " + row.modelData.sizeMib + " MiB  ·  "
                                      + (row.modelData.englishOnly ? "English only" : "Multilingual")
                                font.weight: agents.model === row.modelData.id ? Font.DemiBold : Font.Normal
                                elide: Text.ElideRight
                            }
                            QQC2.Label {
                                Layout.fillWidth: true
                                font: Theme.smallFont
                                opacity: 0.7
                                elide: Text.ElideRight
                                text: {
                                    const d = row.dl
                                    if (d && d.state === "downloading")
                                        return "Downloading " + agents.mib(d.done) + (d.total ? " of " + agents.mib(d.total) : "")
                                               + " MiB" + (d.rate > 0 ? ", " + (d.rate / 1048576).toFixed(1) + " MiB/s" : "")
                                    if (d && d.state === "verifying") return "Checking the download…"
                                    if (d && d.state.failed !== undefined) return "Failed: " + d.state.failed
                                    if (d && d.state === "cancelled") return "Cancelled. Download again to resume where it stopped."
                                    if (row.modelData.installed) return "Downloaded. " + row.modelData.note
                                    return row.modelData.note
                                }
                            }
                            QQC2.ProgressBar {
                                Layout.fillWidth: true
                                visible: row.busy
                                indeterminate: !row.dl || !row.dl.total || row.dl.state === "verifying"
                                value: row.dl && row.dl.total ? row.dl.done / row.dl.total : 0
                            }
                        }
                        QQC2.Button {
                            visible: !row.modelData.installed && !row.busy
                            text: "Download"
                            icon.name: "go-down"
                            onClicked: agents.actionError = win.phone.downloadSpeechModel(row.modelData.id)
                        }
                        QQC2.Button {
                            visible: row.busy
                            text: "Cancel"
                            icon.name: "dialog-cancel"
                            enabled: row.dl && row.dl.state === "downloading"
                            onClicked: win.phone.cancelSpeechDownload(row.modelData.id)
                        }
                        QQC2.Button {
                            visible: row.modelData.installed && !row.busy
                            text: "Delete"
                            icon.name: "edit-delete-remove"
                            onClicked: agents.actionError = win.phone.deleteSpeechModel(row.modelData.id)
                        }
                    }
                }
                InlineMessage {
                    Layout.fillWidth: true
                    visible: agents.actionError.length > 0
                    type: "error"
                    text: agents.actionError
                }
                InlineMessage {
                    Layout.fillWidth: true
                    readonly property var sel: agents.selected()
                    visible: !!sel && !sel.installed
                    type: "warning"
                    text: "The selected model, " + agents.model + ", isn't downloaded yet. Agents can't use gather_speech until it is."
                }
                RowLayout {
                    QQC2.Label {
                        text: {
                            const st = agents.info.status || {}
                            if (st.status === "loaded") return "Loaded and ready."
                            if (st.status === "loading") return "Loading…"
                            if (st.status === "failed") return "Couldn't load it: " + (st.error || "")
                            return ""
                        }
                        visible: text.length > 0
                    }
                    Item { Layout.fillWidth: true }
                    QQC2.Button {
                        text: "Open models folder"
                        icon.name: "folder-open"
                        onClicked: Qt.openUrlExternally(win.phone.speechModelsUrl())
                    }
                }
            }
            PrefSection {
                title: "ONNX Runtime"
                visible: agents.engine === "parakeet"
                description: "Parakeet runs on ONNX Runtime, the same library the agent's voice uses (Text to Speech). Download it here or there; it's one copy."
                RowLayout {
                    Layout.fillWidth: true
                    spacing: Units.largeSpacing
                    readonly property var r: agents.rt.runtime
                    readonly property var st: agents.rt.runtimeStatus || {}
                    readonly property bool busy: !!r && !!r.download && (r.download.state === "downloading" || r.download.state === "verifying")
                    QQC2.Label {
                        Layout.fillWidth: true
                        wrapMode: Text.WordWrap
                        text: {
                            const st = parent.st, r = parent.r
                            if (parent.busy) return r.download.state === "verifying" ? "Unpacking…"
                                : "Downloading " + agents.mib(r.download.done) + (r.download.total ? " of " + agents.mib(r.download.total) : "") + " MiB"
                            if (st.loaded) return "In use: ONNX Runtime " + (st.version || "") + "."
                            if (st.found) return "Found: " + st.found + "."
                            return "Not installed. Parakeet can't load until it is."
                        }
                        color: parent.st.loaded || parent.st.found ? Theme.textColor : Theme.neutralTextColor
                    }
                    QQC2.Button {
                        visible: !!parent.r && !parent.r.installed && !parent.st.found && !parent.busy
                        text: "Download " + (parent.r ? parent.r.sizeMib : 0) + " MiB"
                        icon.name: "go-down"
                        onClicked: agents.actionError = win.phone.downloadSpeechModel("onnxruntime")
                    }
                }
            }
            PrefSection {
                title: "Prompt library"
                description: "Recordings of an IVR's prompts, for agents' wait_for_prompt and identify_prompt: MegaSIP recognizes them on a call by their sound, with no speech model. Point this at the IVR's prompt folder (WAV, Ogg or MP3; subfolders too). A prompt's id is its file name without the extension, with its subfolder: orleans/main-menu.wav is orleans/main-menu. Agents' save_prompt adds prompts here."
                RowLayout {
                    Layout.fillWidth: true
                    readonly property string setting: (win.version, win.draft.promptLibrary || "")
                    QQC2.TextField {
                        Layout.fillWidth: true
                        readOnly: true
                        text: win.phone.promptLibraryPath(parent.setting)
                        QQC2.ToolTip.text: parent.setting ? "" : "MegaSIP's own prompt folder"
                        QQC2.ToolTip.visible: hovered && !parent.setting
                    }
                    QQC2.Button {
                        text: "Choose…"
                        icon.name: "folder-open"
                        onClicked: promptFolderDialog.open()
                    }
                    QQC2.Button {
                        icon.name: "document-open-folder"
                        onClicked: Qt.openUrlExternally(win.phone.promptLibraryUrl(parent.setting))
                        QQC2.ToolTip.text: "Open the folder"
                        QQC2.ToolTip.visible: hovered
                    }
                    QQC2.Button {
                        icon.name: "edit-undo"
                        enabled: parent.setting.length > 0
                        onClicked: { win.set("promptLibrary", ""); win.version++ }
                        QQC2.ToolTip.text: "Use MegaSIP's own prompt folder"
                        QQC2.ToolTip.visible: hovered
                    }
                }
                Dialogs.FolderDialog {
                    id: promptFolderDialog
                    title: "Choose the prompt library folder"
                    onAccepted: {
                        win.set("promptLibrary", decodeURIComponent(selectedFolder.toString().replace(/^file:\/\/\/?(?=[A-Za-z]:)|^file:\/\//, "")))
                        win.version++
                    }
                }
            }
            PrefSection {
                title: "Loading"
                description: "MegaSIP loads the model itself, so the agent never has to warm it up. Loading takes a few seconds and keeps the model in memory (about 200 MB for base.en, 800 MB for Parakeet) until the agent leaves."
                last: true
                QQC2.CheckBox {
                    text: "Pre-load model when agent connects"
                    checked: win.draft.speechPreload ?? true
                    onToggled: win.set("speechPreload", checked)
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: Units.gridUnit * 1.5
                    text: "Off, the model loads when the agent's first call connects instead."
                    wrapMode: Text.WordWrap
                    font: Theme.smallFont
                    opacity: 0.7
                }
            }
        }
    }

    // ================================================================= Text to Speech
    Component {
        id: ttsPage
        ColumnLayout {
            id: tts
            spacing: 0
            readonly property string model: (win.version, win.draft.ttsModel || "kokoro-int8")
            readonly property string runtimePath: (win.version, win.draft.onnxRuntime || "")
            readonly property string voice: (win.version, win.draft.ttsVoice || "af_heart")
            readonly property real speed: (win.version, win.draft.ttsSpeed || 1.0)
            property var info: ({ models: [], runtime: null, runtimeStatus: {}, voices: [], state: {} })
            // Kept apart from info (refreshed twice a second) so the voice list isn't rebuilt
            // under the combo box: rebuilding it reset the selection.
            property var voices: []
            function refresh() {
                const i = JSON.parse(win.phone.ttsInfo(runtimePath))
                if (voices.length !== i.voices.length) voices = i.voices
                info = i
            }
            onRuntimePathChanged: refresh()
            Component.onCompleted: refresh()
            Timer {
                interval: 500
                repeat: true
                running: win.visible
                onTriggered: tts.refresh()
            }
            function mib(bytes) { return (bytes / 1048576).toFixed(0) }
            function progressText(d, note, installed) {
                if (d && d.state === "downloading")
                    return "Downloading " + mib(d.done) + (d.total ? " of " + mib(d.total) : "")
                           + " MiB" + (d.rate > 0 ? ", " + (d.rate / 1048576).toFixed(1) + " MiB/s" : "")
                if (d && d.state === "verifying") return "Checking the download…"
                if (d && d.state.failed !== undefined) return "Failed: " + d.state.failed
                if (d && d.state === "cancelled") return "Cancelled. Download again to resume where it stopped."
                if (installed) return "Downloaded. " + note
                return note
            }
            function selected() {
                for (let m of info.models) if (m.id === model) return m
                return null
            }
            property string actionError: ""
            readonly property var rt: info.runtime
            readonly property var st: info.runtimeStatus || {}
            readonly property bool rtBusy: !!rt && !!rt.download && (rt.download.state === "downloading" || rt.download.state === "verifying")

            PrefSection {
                title: "Voice"
                description: "Lets an AI agent connected over MCP talk into a call (the speak_text tool), for IVRs that take spoken answers. It runs on this computer with the Kokoro voice model; no text or audio leaves it. Recordings played with play_audio need none of this."
                PrefField {
                    label: "Voice"
                    QQC2.ComboBox { wheelEnabled: false
                        Layout.preferredWidth: Units.gridUnit * 18
                        textRole: "t"
                        valueRole: "id"
                        model: tts.voices.map(v => ({ id: v.id, t: v.name + "  ·  " + v.accent + " English, " + (v.female ? "female" : "male") + (v.id === "af_heart" ? " (default)" : "") }))
                        currentIndex: Math.max(0, tts.voices.findIndex(v => v.id === tts.voice))
                        // version++ re-reads the draft, so tts.voice (and the binding above,
                        // and Try it) follow the choice.
                        onActivated: i => { win.set("ttsVoice", tts.voices[i].id); win.version++ }
                    }
                }
                PrefField {
                    label: "Speed"
                    RowLayout {
                        QQC2.Slider {
                            id: speedSlider
                            Layout.preferredWidth: Units.gridUnit * 12
                            from: 0.5; to: 2.0; stepSize: 0.05
                            value: tts.speed
                            onMoved: win.set("ttsSpeed", Math.round(value * 100) / 100)
                        }
                        QQC2.Label { text: speedSlider.value.toFixed(2) + "×" }
                    }
                }
                PrefField {
                    label: "Try it"
                    RowLayout {
                        QQC2.TextField {
                            id: sample
                            Layout.preferredWidth: Units.gridUnit * 18
                            text: "Hi, I'd like to check my account balance, please."
                        }
                        QQC2.Button {
                            text: "Play"
                            icon.name: "media-playback-start"
                            onClicked: tts.actionError = win.phone.previewVoice(tts.model, tts.runtimePath, tts.voice, speedSlider.value, sample.text)
                        }
                    }
                }
            }
            PrefSection {
                title: "Model"
                description: "Kokoro-82M (Apache-2.0). The smaller model sounds as good as the others on a phone call and is the quickest to make speech. Models aren't part of MegaSIP: download the one you pick here. All three share the 27 MiB voices file."
                Repeater {
                    model: tts.info.models
                    delegate: RowLayout {
                        id: trow
                        required property var modelData
                        readonly property var dl: modelData.download
                        readonly property bool busy: !!dl && (dl.state === "downloading" || dl.state === "verifying")
                        Layout.fillWidth: true
                        spacing: Units.largeSpacing
                        QQC2.RadioButton {
                            checked: tts.model === trow.modelData.id
                            onToggled: if (checked) { win.set("ttsModel", trow.modelData.id); win.version++ }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: trow.modelData.id + (trow.modelData.id === "kokoro-int8" ? " (default)" : "")
                                      + "  ·  " + trow.modelData.sizeMib + " MiB"
                                font.weight: tts.model === trow.modelData.id ? Font.DemiBold : Font.Normal
                                elide: Text.ElideRight
                            }
                            QQC2.Label {
                                Layout.fillWidth: true
                                font: Theme.smallFont
                                opacity: 0.7
                                elide: Text.ElideRight
                                text: tts.progressText(trow.dl, trow.modelData.note, trow.modelData.installed)
                            }
                            QQC2.ProgressBar {
                                Layout.fillWidth: true
                                visible: trow.busy
                                indeterminate: !trow.dl || !trow.dl.total || trow.dl.state === "verifying"
                                value: trow.dl && trow.dl.total ? trow.dl.done / trow.dl.total : 0
                            }
                        }
                        QQC2.Button {
                            visible: !trow.modelData.installed && !trow.busy
                            text: "Download"
                            icon.name: "go-down"
                            onClicked: tts.actionError = win.phone.downloadSpeechModel(trow.modelData.id)
                        }
                        QQC2.Button {
                            visible: trow.busy
                            text: "Cancel"
                            icon.name: "dialog-cancel"
                            enabled: trow.dl && trow.dl.state === "downloading"
                            onClicked: win.phone.cancelSpeechDownload(trow.modelData.id)
                        }
                        QQC2.Button {
                            visible: trow.modelData.installed && !trow.busy
                            text: "Delete"
                            icon.name: "edit-delete-remove"
                            onClicked: tts.actionError = win.phone.deleteSpeechModel(trow.modelData.id)
                        }
                    }
                }
                InlineMessage {
                    Layout.fillWidth: true
                    readonly property var sel: tts.selected()
                    visible: !!sel && !sel.installed
                    type: "warning"
                    text: "The selected model, " + tts.model + ", isn't downloaded yet. Agents can't use speak_text until it is."
                }
            }
            PrefSection {
                title: "ONNX Runtime"
                description: "The engine Kokoro runs on, from Microsoft (MIT license). MegaSIP loads it only when an agent speaks. Download Microsoft's build here, or MegaSIP uses one your system already has (version " + (tts.info.minRuntime || "1.21") + " or newer)."
                QQC2.Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    text: {
                        const st = tts.st
                        if (st.loaded) return "In use: ONNX Runtime " + (st.version || "") + " from " + st.loaded
                        if (st.found) return "Found: " + st.found + ". It loads when an agent first speaks."
                        return "Not installed. Agents can't use speak_text until it is."
                    }
                    color: tts.st.loaded || tts.st.found ? Theme.textColor : Theme.neutralTextColor
                }
                RowLayout {
                    visible: !!tts.rt
                    Layout.fillWidth: true
                    spacing: Units.largeSpacing
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        QQC2.Label {
                            Layout.fillWidth: true
                            text: "MegaSIP's own copy  ·  " + (tts.rt ? tts.rt.sizeMib : 0) + " MiB download"
                        }
                        QQC2.Label {
                            Layout.fillWidth: true
                            font: Theme.smallFont
                            opacity: 0.7
                            elide: Text.ElideRight
                            text: {
                                const rt = tts.rt
                                return rt ? tts.progressText(rt.download, rt.note, rt.installed) : ""
                            }
                        }
                        QQC2.ProgressBar {
                            Layout.fillWidth: true
                            readonly property var d: tts.rt ? tts.rt.download : null
                            visible: tts.rtBusy
                            indeterminate: !d || !d.total || d.state === "verifying"
                            value: d && d.total ? d.done / d.total : 0
                        }
                    }
                    QQC2.Button {
                        visible: !!tts.rt && !tts.rt.installed && !tts.rtBusy
                        text: "Download"
                        icon.name: "go-down"
                        onClicked: tts.actionError = win.phone.downloadSpeechModel("onnxruntime")
                    }
                    QQC2.Button {
                        visible: tts.rtBusy
                        text: "Cancel"
                        icon.name: "dialog-cancel"
                        onClicked: win.phone.cancelSpeechDownload("onnxruntime")
                    }
                    QQC2.Button {
                        visible: !!tts.rt && tts.rt.installed && !tts.rtBusy
                        text: "Delete"
                        icon.name: "edit-delete-remove"
                        onClicked: tts.actionError = win.phone.deleteSpeechModel("onnxruntime")
                    }
                }
                PrefField {
                    label: "Library"
                    hint: "Leave empty to find one: MegaSIP's own copy first, then your system's. A change takes effect when MegaSIP restarts."
                    RowLayout {
                        QQC2.TextField {
                            Layout.preferredWidth: Units.gridUnit * 16
                            readOnly: true
                            placeholderText: "Automatic"
                            text: tts.runtimePath
                        }
                        QQC2.Button {
                            text: "Choose…"
                            icon.name: "folder-open"
                            onClicked: runtimeDialog.open()
                        }
                        QQC2.Button {
                            icon.name: "edit-undo"
                            enabled: tts.runtimePath.length > 0
                            onClicked: { win.set("onnxRuntime", ""); win.version++ }
                            QQC2.ToolTip.text: "Find it automatically"
                            QQC2.ToolTip.visible: hovered
                        }
                    }
                }
                Dialogs.FileDialog {
                    id: runtimeDialog
                    title: "Choose the ONNX Runtime library"
                    nameFilters: ["ONNX Runtime (*onnxruntime*.so* *onnxruntime*.dll *onnxruntime*.dylib)", "All files (*)"]
                    onAccepted: {
                        win.set("onnxRuntime", decodeURIComponent(selectedFile.toString().replace(/^file:\/\/\/?(?=[A-Za-z]:)|^file:\/\//, "")))
                        win.version++
                    }
                }
                InlineMessage {
                    Layout.fillWidth: true
                    visible: tts.actionError.length > 0
                    type: "error"
                    text: tts.actionError
                }
            }
            PrefSection {
                title: "Loading"
                description: "Loading takes a second or two and keeps the model in memory (about 300 MB for kokoro-int8) until MegaSIP exits."
                last: true
                QQC2.CheckBox {
                    text: "Pre-load voice when agent connects"
                    checked: win.draft.ttsPreload ?? true
                    onToggled: win.set("ttsPreload", checked)
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: Units.gridUnit * 1.5
                    text: "Off, it loads when the agent first speaks, so that first sentence starts a little later."
                    wrapMode: Text.WordWrap
                    font: Theme.smallFont
                    opacity: 0.7
                }
            }
        }
    }

    // ================================================================= About
    Component {
        id: aboutPage
        ColumnLayout {
            id: about
            spacing: 0
            readonly property var upd: win.phone.updateJson ? JSON.parse(win.phone.updateJson) : ({})
            PrefSection {
                title: "MegaSIP " + win.phone.appVersion()
                description: "A voice-only SIP softphone for Linux and Windows, in the spirit of MicroSIP."
                QQC2.Label {
                    text: "Released under the GNU General Public License, version 3 or later."
                    wrapMode: Text.WordWrap
                    Layout.fillWidth: true
                    opacity: 0.8
                }
                QQC2.Label {
                    text: "For other licensing terms, send an email to: licensing@megasip.dev"
                    wrapMode: Text.WordWrap
                    Layout.fillWidth: true
                    opacity: 0.8
                }
                QQC2.Button {
                    text: "Project page"
                    icon.name: "go-next"
                    onClicked: Qt.openUrlExternally("https://github.com/tmcqueen/megasip")
                }
            }
            PrefSection {
                title: "Updates"
                description: "MegaSIP asks GitHub whether a newer release is out. It only tells you: download the .deb, .rpm, tarball or Windows zip from the release page yourself."
                last: true
                QQC2.CheckBox {
                    text: "Check for a new version when MegaSIP starts"
                    checked: win.draft.checkForUpdates ?? true
                    onToggled: win.set("checkForUpdates", checked)
                }
                RowLayout {
                    spacing: Units.largeSpacing
                    QQC2.Button {
                        text: "Check for updates"
                        icon.name: "view-history"
                        enabled: about.upd.state !== "checking"
                        onClicked: win.phone.checkForUpdates(true)
                    }
                    QQC2.BusyIndicator {
                        visible: running
                        running: about.upd.state === "checking"
                        implicitWidth: Units.iconSizes.smallMedium
                        implicitHeight: Units.iconSizes.smallMedium
                    }
                }
            }
            InlineMessage {
                Layout.fillWidth: true
                Layout.topMargin: Units.largeSpacing
                readonly property var upd: about.upd
                visible: upd.state === "current" || upd.state === "available" || upd.state === "error"
                type: upd.state === "available" ? "information" : upd.state === "error" ? "warning" : "positive"
                text: upd.state === "available" ? `MegaSIP ${upd.latest} is available. You have ${win.phone.appVersion()}.`
                    : upd.state === "current" ? `You have the latest version (${win.phone.appVersion()}).`
                    : upd.state === "error" ? `Couldn't check for updates: ${upd.error}.`
                    : ""
                actionText: upd.state === "available" ? "Open the release page"
                    : upd.state === "error" ? "Open releases" : ""
                onActionTriggered: Qt.openUrlExternally(upd.url)
            }
        }
    }
}
