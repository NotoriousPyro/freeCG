import { Injectable } from '@nestjs/common';

@Injectable()
export class UsersService {
  findAll() { return []; }
  create(name: string) { return name; }
}
