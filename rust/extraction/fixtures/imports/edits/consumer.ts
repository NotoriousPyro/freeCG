import type Foo from "./alt";

import { helper, helper as assist } from "./bar";

export function run(model: Foo): number {
  return helper() + assist() + model.label.length;
}
