package app
class RateViewManager : SimpleViewManager<RateView>() {
  @ReactProp(name = "color")
  fun setColor(view: RateView, color: String) { }
}
