import { helper, helper as assist } from "./util";
import { greet as importedGreeting } from "./other";
import { LIMIT } from "./util";
import { Square } from "./shape";

function greet(): string {
  return "local";
}

export function run(): string {
  const value = helper() + assist() + LIMIT;
  return importedGreeting() + value;
}

const box = new Square();
greet();
