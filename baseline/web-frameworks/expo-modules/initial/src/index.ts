import { requireNativeModule } from 'expo-modules-core';
const Haptics = requireNativeModule('ExpoHaptics');
const cache = new Map<string, string>();
export async function impactAsync() { return await Haptics.impactNative('light'); }
export function reset() { cache.clear(); }
