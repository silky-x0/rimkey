---
status: Accepted
date: 2026-12-24
---

# evdev and the input group on Linux

On Linux, Rimkey reads the touchpad and the keyboards through evdev and taps the Mask Key through `/dev/uinput`. Wayland gives a program no keys or touches outside its own windows, so this is the only way that works on every compositor. The user joins the `input` group, and a udev rule gives that group `/dev/uinput`. Rimkey takes the touchpad only in Zone Mode and during a Recording. It reads keys but never takes them, and the kernel gives the touchpad back if Rimkey ends or crashes.

## Consequences

The `input` group is not limited to Rimkey: every program of the user can then read all keys, passwords included, and press keys itself. The README says so before the commands and explains how to undo them.

## Considered Options

- udev `uaccess` tags: not chosen; reason not recorded.
- A setgid binary: not chosen; reason not recorded.
- A small privileged helper: not chosen; reason not recorded.
