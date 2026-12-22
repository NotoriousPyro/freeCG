import { Get } from './decorators';
export class Fetcher {
  @Get('remote')
  load() { return 1; }
}
