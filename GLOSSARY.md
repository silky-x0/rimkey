# Rimkey

Rimkey turns a laptop touchpad into a control surface while a key is held, and gives it back when the key is released.

## Language

**Trigger Key**:
The key that is held to turn the touchpad into a control surface.
_Avoid_: Modifier, hotkey, activation key

**Zone Mode**:
The state in which the touchpad controls Rimkey instead of the pointer. It lasts while the Trigger Key is held, and ends early if any other key is pressed.
_Avoid_: Active mode, control mode

**Zone**:
A region of the touchpad with its own behaviour in Zone Mode. A touch belongs to the Zone where it started until the finger lifts.
_Avoid_: Area, region, strip

**Slider**:
A Zone that changes a value by how far the finger slides, regardless of where it first touched.
_Avoid_: Edge, bar

**Seek Strip**:
A Zone that moves playback backward or forward in steps as the finger slides.
_Avoid_: Scrubber, timeline

**Button Row**:
A Zone divided into Buttons, each of which runs one Action.
_Avoid_: Toolbar, top bar

**Canvas**:
The Zone in the middle of the touchpad where Shapes are drawn.
_Avoid_: Drawing area, centre

**Shape**:
A single-finger stroke that the user has recorded and bound to an Action. Drawing direction does not matter.
_Avoid_: Gesture, symbol

**Sample**:
One recorded drawing of a Shape. Each Shape has three.
_Avoid_: Example, template

**Action**:
Something Rimkey does on the user's behalf when a Button or Shape is used, either built in or a custom shell command.
_Avoid_: Command, task

**Overlay**:
The on-screen picture of the Zones and the current touch, shown during Zone Mode.
_Avoid_: OSD, HUD, popup
