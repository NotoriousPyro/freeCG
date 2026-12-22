import { saveUser } from '../services/user';
export function listUsers(req: any, res: any) { res.json([]); }
export function createUser(req: any, res: any) { res.json(saveUser(req.body)); }
