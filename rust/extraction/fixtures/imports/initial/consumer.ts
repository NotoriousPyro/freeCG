import type Foo from "./foo";

import { helper, helper as assist } from "./bar";

export function run(model: Foo): number {
  return helper() + assist() + model.label.length;
}
