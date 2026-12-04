_:
{
  lib,
  config,
  ...
}:
let
  inherit (lib) mkDefault mkIf;
in
{
  options.stylix.targets.tethum.enable = config.lib.stylix.mkEnableTarget "tethum" true;

  config = mkIf (config.stylix.enable && config.stylix.targets.tethum.enable) {
    programs.tethum.settings = {
      cursor = mkIf (config.stylix.cursor != null) {
        size = mkDefault config.stylix.cursor.size;
        theme = mkDefault config.stylix.cursor.name;
      };
      layout.focus-ring.enable = mkDefault false;
      casts.color = mkDefault config.lib.stylix.colors.withHashtag.base0E;
      layout.border = with config.lib.stylix.colors.withHashtag; {
        enable = mkDefault true;
        active = mkDefault { color = base0D; };
        inactive = mkDefault { color = base03; };
      };
    };
  };
}
