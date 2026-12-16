# SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
# SPDX-License-Identifier: Apache-2.0
{
  lib,
  pkgs,
  crane,
}:
let
  craneLib = crane.mkLib pkgs;

  # Common arguments can be set here to avoid repeating them later
  # Note: changes here will rebuild all dependency crates
  commonArgs = {
    src = ./.;
    strictDeps = true;

    # Add metadata from Cargo.toml
    pname = "ghaf-device-applet";
    version = "0.1.0";

    # Links the libraries libcosmic dlopen()s and wraps the binary with the
    # COSMIC icon and default-theme data dirs, as nixpkgs COSMIC apps do.
    nativeBuildInputs = with pkgs; [
      pkg-config
      libcosmicAppHook
    ];

    # Environment variables for build
    CARGO_BUILD_INCREMENTAL = "false";
    RUST_BACKTRACE = "1";

    # Pin the tree hash of every git dependency in Cargo.lock. Without these,
    # crane resolves each one with `builtins.fetchGit { allRefs = true; }` at
    # evaluation time, which mirrors every ref the remote advertises -- GitHub
    # serves refs/pull/* -- and prints the whole fetch to the eval log. Given a
    # hash, crane uses a plain fetchgit derivation instead, so the checkout is
    # substitutable and evaluation stays offline.
    # Regenerate after any cargo update that moves a revision: crane reports the
    # expected value as a hash mismatch.
    outputHashes = {
      "git+https://github.com/iced-rs/cryoglyph.git?rev=e429a025df36ab8145708acb309080ae3deec17a#e429a025df36ab8145708acb309080ae3deec17a" =
        "sha256-10JUHl1ktbqLaReuiU3HPa4r2KvsoryyJoF3BFoge3U=";
      "git+https://github.com/jackpot51/rust-atomicwrites#043ab4859d53ffd3d55334685303d8df39c9f768" =
        "sha256-QZSuGPrJXh+svMeFWqAXoqZQxLq/WfIiamqvjJNVhxA=";
      "git+https://github.com/pop-os/cosmic-panel#3ce6ce1cec97669f91e809962d9446aaefe8a06e" =
        "sha256-XoWZqGAGZcPuU73r0utpst0vJwVNkvUAEpegpT3/m5k=";
      "git+https://github.com/pop-os/cosmic-protocols?rev=c0cff4d#c0cff4db14c37ed954983158e4055aa94c7741d9" =
        "sha256-FL2YkCVrJ6JWUGMDg+jJJa51oar/PWDfgPgCyjcv6gk=";
      "git+https://github.com/pop-os/dbus-settings-bindings#eed01dd3609e90e3c8cd043656734c500956c793" =
        "sha256-LYIR+qK+hCBVV+bfVWz2jvH5fGvfNTcryKqfe5n8Gog=";
      "git+https://github.com/pop-os/freedesktop-icons#ab4c57b8e416c6af9297cb04d101889896fd9a92" =
        "sha256-tPriTi5L0mFMHjo5xpF5cmKGHqlX3WUO7EZAgVdBpS4=";
      "git+https://github.com/pop-os/libcosmic#430f3d48a97d8779f9c1985473912e594ccca1ae" =
        "sha256-G90ZcQXnGnDWY39JvJw4lrVa8uFgpLjqFvw/L9JYhi8=";
      "git+https://github.com/pop-os/smithay-clipboard?tag=sctk-0.20#859b02c88f45c554049a67c6ddeec1692ce0e20b" =
        "sha256-GojAFRbhJcP0Rpr+v9WOivgW9x38PZdeBWTbMhkDB3A=";
      "git+https://github.com/pop-os/softbuffer?tag=cosmic-4.0#c2b2c19ddb38ff17495643699f97cb1f2064a1be" =
        "sha256-9Ret/nfieBFl4yJ9TddyWsSuS7sI4QAza/TZrxYMb+I=";
      "git+https://github.com/pop-os/window_clipboard.git?tag=sctk-0.20#f68595ee0e62fbd6589f4709b5aaa5c3c7ea5f6c" =
        "sha256-WO3JFbE+6ESRAfkxrnEFeZyGuhUHLOKOVHcGQyHwoK0=";
      "git+https://github.com/pop-os/winit.git?rev=9567503#9567503d34130113e36b0167a2b8829c3756e429" =
        "sha256-/H+D2Szeaufte6gbGQelOcvU4JhncJ9k9XTFr0q7PTw=";
      "git+https://github.com/wash2/accesskit?rev=6c20249#6c20249d3b9fd45e7002efad9f6b6171a9257912" =
        "sha256-6TWK4HXc2a4XSf13/nksZoihMqZurQ7tBGY8+2DaPuY=";
    };
  };

  # Build only the cargo dependencies (for caching)
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  # Run cargo test
  cargoTest = craneLib.cargoTest (commonArgs // { inherit cargoArtifacts; });

  # Run cargo clippy for linting
  cargoClippy = craneLib.cargoClippy (
    commonArgs
    // {
      inherit cargoArtifacts;
      cargoClippyExtraArgs = "--all-targets -- --deny warnings";
    }
  );

  # Build the actual application
  ghaf-device-applet = craneLib.buildPackage (
    commonArgs
    // {
      inherit cargoArtifacts;

      passthru.tests = {
        inherit cargoTest cargoClippy;
      };

      postInstall = ''
        mv "$out/bin/ghaf-device-applet" "$out/bin/cosmic-applet-devices"
        install -Dm644 data/ae.tii.CosmicAppletDevices.desktop -t $out/share/applications
        install -Dm644 data/icons/scalable/status/*.svg -t $out/share/icons/hicolor/scalable/status
      '';

      meta = {
        description = "COSMIC panel applet for Ghaf device passthrough and privacy";
        longDescription = ''
          Lists the devices passed through to Ghaf VMs, lets the user block
          each one, move it to another allowed VM, or block the microphone,
          camera, Wi-Fi and Bluetooth at once, through the device manager
          (vhotplug) API. Also provides the ghaf-kill-switch command.
        '';
        homepage = "https://github.com/tiiuae/ghafpkgs";
        license = lib.licenses.asl20;
        platforms = [
          "x86_64-linux"
          "aarch64-linux"
        ];
        mainProgram = "cosmic-applet-devices";
      };
    }
  );
in
ghaf-device-applet
