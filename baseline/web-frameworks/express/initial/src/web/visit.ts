import { router } from '@inertiajs/react';
import { saveUser } from '../services/user';
export function visit() { router.post('/users', saveUser, {}); }
