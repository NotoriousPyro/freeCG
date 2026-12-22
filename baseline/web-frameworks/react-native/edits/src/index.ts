import { NativeModules } from 'react-native';
export function ping() { return NativeModules.RNThing.pingDevice(); }
export function locate() { return NativeModules.RNThing.currentPosition(false); }
