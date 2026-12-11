# Nix Flake Usage

## Run

```bash
nix run path:.

# With params
nix run path:. -- --help

```

## Home-manager module

Add input:

```nix
inputs = {
    allonzy.url = "path:/path/to/allonzy";
}
```

Enable allonzy:

``` nix
{
  inputs,
  ...
}: {
  # Add the Home Manager module
  imports = [inputs.allonzy.homeManagerModules.default];

  programs.allonzy = {
    enable = true;
    # systemd = false;
    # package = inputs.allonzy.packages.${pkgs.stdenv.hostPlatform.system}.default
    # Optional configuration in nix syntax, see config.toml for available options
    # settings = { };
    };
  };
}

```
