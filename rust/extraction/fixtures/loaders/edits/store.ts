export class Warehouse {
    static async open(): Promise<Warehouse> { return new Warehouse(); }
    deliverParcel(): void {}
}
export default Warehouse;
