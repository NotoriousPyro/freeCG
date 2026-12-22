export function ping(req: any, res: any) { res.json(status()); }
export function status() { return { ok: true }; }
