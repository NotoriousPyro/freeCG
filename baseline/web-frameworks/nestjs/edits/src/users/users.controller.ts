import { Controller, Get, Put } from '@nestjs/common';
import { UsersService } from './users.service';

@Controller('people')
export class UsersController {
  constructor(private readonly users: UsersService) {}

  @Get('all')
  findAll() { return this.users.findAll(); }

  @Put(':id')
  rename() { return this.users.create('x'); }
}
