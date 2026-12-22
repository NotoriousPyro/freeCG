import SwiftUI

struct HomeView: View {
    var body: some View { RowView() }
}

struct RowView: Equatable, View {
    var body: some View { Text("row") }
}

struct Shake: ViewModifier {
    func body(content: Content) -> some View { content }
}
// struct OldView: View {}
