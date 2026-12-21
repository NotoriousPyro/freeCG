import { M10mEngine } from "./m10mcore";

import { M10mAltEngine } from "./m10malt";

export function m10mDrive(vehicle: M10mEngine): number {
  return vehicle.run();
}

export function m10mStart(): string {
  M10mEngine.boot();
  const m10mUnit = new M10mAltEngine();
  m10mUnit.run();
  return m10mDrive(new M10mEngine()).toString();
}
