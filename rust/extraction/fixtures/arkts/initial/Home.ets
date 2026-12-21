@Entry
@Component
struct Home {
  @State count: number = 0
  increment() { this.count++ }
  build() {
    Column() {
      Badge()
      Text('Hello').fontSize(16).onClick(this.increment)
    }
  }
}
