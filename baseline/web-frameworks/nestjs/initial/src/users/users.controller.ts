import { Body, Controller, Delete, Get, HttpCode, Param, Post, Query, UseGuards } from '@nestjs/common';
import { AuthGuard } from '../auth/auth.guard';
import { UsersService } from './users.service';

@Controller('users')
export class UsersController {
  constructor(private readonly users: UsersService) {}

  // @Get('commented')
  @Get()
  findAll(@Query() query: string) { return this.users.findAll(); }

  @Post('new')
  @HttpCode(201)
  @UseGuards(AuthGuard)
  async create(@Body() name: string) { return this.users.create(name); }

  @Delete(':id')
  remove(@Param('id') id: string) { return id; }
}

@Controller({ path: 'ping' })
export class PingController {
  @Get(['a', 'b'])
  findAll() { return 'pong'; }
}
