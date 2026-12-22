import { Router } from 'express';
import { listUsers } from '../controllers/user';
import { remove } from '../files/remove';

const router = Router();
router.get('/all', listUsers);
router.delete('/:id', remove);
export default router;
