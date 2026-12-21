async function loadWarehouse(): Promise<typeof import('./store')> {
    try {
        return await import('./store');
    } catch (err) { throw err; }
}
export async function ship() {
    const { default: Store } = await loadWarehouse();
    const item = await Store.open();
    item.deliverParcel();
}
