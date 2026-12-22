import { SubscribeMessage, WebSocketGateway } from '@nestjs/websockets';
import { EventPattern, MessagePattern } from '@nestjs/microservices';

@WebSocketGateway({ namespace: 'chat' })
export class ChatGateway {
  @SubscribeMessage('message')
  handleMessage(data: string) { return data; }
}

export class MathHandlers {
  @MessagePattern({ cmd: 'sum' })
  accumulate(data: number[]) { return data.length; }

  @EventPattern('user.created')
  handleCreated() {}
}
