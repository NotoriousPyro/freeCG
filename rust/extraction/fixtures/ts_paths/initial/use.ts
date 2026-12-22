import { libFn } from "./lib";

export function useLib(): string {
  return "use:" + libFn();
}
