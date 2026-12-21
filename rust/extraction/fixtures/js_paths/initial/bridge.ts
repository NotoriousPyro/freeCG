import { libFn } from "./lib";

export function bridgeLib() {
  return "bridge:" + libFn();
}
