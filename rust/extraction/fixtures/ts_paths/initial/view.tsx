import { libFn } from "./lib";

export function viewLib(): string {
  return "view:" + libFn();
}
