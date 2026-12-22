import { NativeModules, NativeEventEmitter } from 'react-native';
import NativeClock from './NativeClock';
const { RNThing } = NativeModules;
const queue = new Map<string, number>();

export function ping() { return NativeModules.RNThing.pingDevice(); }
export function locate() { return RNThing.currentPosition(true); }
export function now() { return NativeClock.readClock(); }
export function drop() { return queue.clear(); }
export function listen() { return new NativeEventEmitter(RNThing).addListener('x', drop); }
