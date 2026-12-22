import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
class HapticsModule : Module() {
  override fun definition() = ModuleDefinition {
    Name("ExpoHaptics")
    AsyncFunction<Unit>("impactNative") { }
  }
}
