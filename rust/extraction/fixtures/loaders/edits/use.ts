async function loadWarehouse(): Promise<typeof import('./store')> {
    try {
        return await import('./store');
    } catch (err) { throw err; }
}
export async function ship() {
    const { default: Store } = await loadWarehouse();
    let item: Awaited<ReturnType<typeof Store.open>>;
    item = await Store.open();
    item.deliverParcel();
}
