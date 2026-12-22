package app
class ClockModule(context: ReactApplicationContext) : ReactContextBaseJavaModule(context) {
  override fun getName() = "Clock"
  @ReactMethod fun readClock(): Double { return 1.0 }
}
