import ExpoModulesCore
public class HapticsModule: Module {
  public func definition() -> ModuleDefinition {
    Name("ExpoHaptics")
    Constants("limits") { [:] }
    AsyncFunction("impactNative") { (style: String) in run(style) }
    Function("clear") { }
    Property("enabled") { true }
    // Function("commentedOut") { }
  }
  private func run(_ style: String) {}
}
