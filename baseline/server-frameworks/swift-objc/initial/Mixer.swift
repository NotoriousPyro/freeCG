import Foundation

class Mixer: NSObject {
    @objc
    func mix(track: String) { }

    var padding = 1
    var spacing = 2

    func hidden(track: String) { }

    func go(player: Player) {
        player.fade(forDuration: 3)
        player.playSong("x", withVolume: 2)
    }
}
