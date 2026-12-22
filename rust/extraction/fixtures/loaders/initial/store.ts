export class Warehouse {
    static async open(): Promise<Warehouse> { return new Warehouse(); }
    deliverItem(): void {}
}
export default Warehouse;
