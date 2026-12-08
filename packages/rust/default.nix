# SPDX-FileCopyrightText: 2022-2026 TII (SSRC) and the Ghaf contributors
# SPDX-License-Identifier: Apache-2.0
{
  callPackage,
  crane,
  ghafFortivpnSrc,
}:
{
  ghaf-applet-devices = callPackage ./ghaf-applet-devices { inherit crane; };
  ghaf-applet-monitor = callPackage ./ghaf-applet-monitor { inherit crane; };
  ghaf-fortivpn = callPackage ./ghaf-fortivpn {
    inherit crane ghafFortivpnSrc;
    component = "gui";
  };
  ghaf-fortivpn-service = callPackage ./ghaf-fortivpn {
    inherit crane ghafFortivpnSrc;
    component = "service";
  };
  ghaf-mem-manager = callPackage ./ghaf-mem-manager { inherit crane; };
  ghaf-nw-packet-forwarder = callPackage ./ghaf-nw-packet-forwarder { inherit crane; };
}
