import QtQuick

// A small robot head, drawn rather than taken from the icon theme so it looks the same
// everywhere and can be tinted: the agent button's icon.
Item {
    id: icon
    property color color: Theme.textColor
    implicitWidth: Units.iconSizes.smallMedium
    implicitHeight: implicitWidth

    readonly property real u: width / 16

    // Antenna
    Rectangle {
        x: 7.25 * icon.u; y: 1.5 * icon.u
        width: 1.5 * icon.u; height: 2.5 * icon.u
        color: icon.color
    }
    Rectangle {
        x: 6.5 * icon.u; y: 0.25 * icon.u
        width: 3 * icon.u; height: width
        radius: width / 2
        color: icon.color
    }
    // Ears
    Rectangle {
        x: 0.5 * icon.u; y: 7.5 * icon.u
        width: 1.5 * icon.u; height: 4 * icon.u
        radius: 0.5 * icon.u
        color: icon.color
    }
    Rectangle {
        x: 14 * icon.u; y: 7.5 * icon.u
        width: 1.5 * icon.u; height: 4 * icon.u
        radius: 0.5 * icon.u
        color: icon.color
    }
    // Head, with eyes and a mouth cut out of it
    Rectangle {
        x: 2 * icon.u; y: 4 * icon.u
        width: 12 * icon.u; height: 11 * icon.u
        radius: 2.5 * icon.u
        color: icon.color
        Rectangle {
            x: 2.5 * icon.u; y: 3 * icon.u
            width: 2.5 * icon.u; height: width
            radius: width / 2
            color: Theme.backgroundColor
        }
        Rectangle {
            x: 7 * icon.u; y: 3 * icon.u
            width: 2.5 * icon.u; height: width
            radius: width / 2
            color: Theme.backgroundColor
        }
        Rectangle {
            x: 3.5 * icon.u; y: 7.5 * icon.u
            width: 5 * icon.u; height: 1.25 * icon.u
            radius: height / 2
            color: Theme.backgroundColor
        }
    }
}
