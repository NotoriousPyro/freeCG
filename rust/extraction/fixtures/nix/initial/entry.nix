{ pkgs, config }:
let
  double = x: x + x;
  run = n: double n;
  other = n: foreignOnly n;
in {
  imports = [ ./common.nix ];
  app = builtins.import ./alpha;
  helper = pkgs.callPackage ./helper.nix {};
  dynamic = import config.path;
  channel = import <nixpkgs>;
  config.services.agent.enable = true;
  config.services.agent.ports = [ 80 ];
  value = run 21;
}
