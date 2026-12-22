import express from 'express';
import usersRouter from './routes/users';
import { requireLogin } from './middleware/auth';
import * as health from './health';

const app = express();
// app.get('/commented', health.ping);
app.use('/users', requireLogin, usersRouter);
app.get('/health', health.ping);
app.use('json spaces', 2);
const sample = `
app.get('/quoted', health.ping);
`;
app.all('/echo', echo);

function echo(req: any, res: any) { res.send(sample); }
export default app;
