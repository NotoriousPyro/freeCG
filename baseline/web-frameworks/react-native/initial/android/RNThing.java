package app;
public class RNThing extends ReactContextBaseJavaModule {
  @Override public String getName() { return "RNThing"; }
  @ReactMethod public void pingDevice(Callback cb) {}
  @ReactMethod public void currentPosition(boolean precise) {}
}
