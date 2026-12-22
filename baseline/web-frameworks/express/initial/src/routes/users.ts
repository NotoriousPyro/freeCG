import { Router } from 'express';
import { listUsers, createUser as create } from '../controllers/user';
import { requireLogin, validateBody } from '../middleware/auth';
import { saveUser } from '../services/user';
import * as audit from '../services/audit';

const router = Router();
router.get('/', listUsers);
router.post('/', requireLogin, validateBody, create);
router.put('/:id', async (req, res) => {
  const user = await saveUser(req.body);
  audit.record(user);
  if (!user) return res.sendStatus(404);
  res.json(user);
});
router.delete('/:id', remove);
router.patch('/:id', (req, res) => res.json(saveUser(req.body)));
export default router;
