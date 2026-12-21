import { M10mEngine } from "./m10mcore";

export function m10mDrive(vehicle: M10mEngine): number {
  return vehicle.run();
}

export function m10mStart(): string {
  M10mEngine.boot();
  const m10mUnit = new M10mEngine();
  m10mUnit.run();
  return m10mDrive(m10mUnit).toString();
}
