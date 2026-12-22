-module(palette).
-callback shade(integer()) -> integer().
-export([dispatch/2, wrong/2]).

dispatch(Mod, Value) -> Mod:shade(Value).
wrong(Mod, Value) -> Mod:shade(Value, Value).
