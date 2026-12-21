import { ClassA } from "./m10fclasses";
import { DeliveryFactory } from "./m10fprovider";

export class M10fService {
  useStatic(): void {
    const item = DeliveryFactory.open();
    item.deliver();
  }

  async useAsync(): Promise<void> {
    const item = await this.createItem();
    item.notify();
  }

  createItem(): Promise<ClassA> {
    return Promise.resolve(ClassA.open());
  }
}
