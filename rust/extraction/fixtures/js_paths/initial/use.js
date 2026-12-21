import { libFn } from "./lib";

export function useLib() {
  return "use:" + libFn();
}
