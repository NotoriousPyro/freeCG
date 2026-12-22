import { helper, helper as assist } from "./util";
import { greet } from "./alt";
import { LIMIT } from "./util";
import { Square } from "./shape";

export function run(): string {
  const value = helper() + assist() + LIMIT;
  return greet() + value;
}

const box = new Square();
greet();
