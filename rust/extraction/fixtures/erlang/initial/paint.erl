-module(paint).
-export([run/1, external/1]).
-include("paint.hrl").

-spec run(integer()) -> integer().
run(0) -> 0;
run(N) -> ink:shade(adjust(N)).

adjust(N) -> N + ?OFFSET.
external(N) -> ink:shade(N).
