package app;
public class ChartManager extends SimpleViewManager<Chart> {
  @ReactProp(name = "values")
  public void setValues(Chart view, String values) {}
  @ReactProp(name = "title")
  public void setTitle(Chart view, String title) {}
}
