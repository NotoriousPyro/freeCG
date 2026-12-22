import { Args, Mutation, Query, Resolver } from '@nestjs/graphql';

@Resolver(() => String)
export class CatsResolver {
  @Query(() => [String])
  cats() { return []; }

  @Query(() => String, { name: 'cat' })
  getCat(@Args('id') id: string) { return id; }

  @Mutation(() => String)
  addCat() { return ''; }
}
