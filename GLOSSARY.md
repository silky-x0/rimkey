# Rimkey

Rimkey turns a laptop touchpad into a control surface while a key is held, and gives it back when the key is released.

## Language

### Zone Mode

**Trigger Key**:
The key that is held to turn the touchpad into a control surface: Ctrl, Super (Win on Windows) or Alt on either side, or Menu. The default is Left Alt.
_Avoid_: Modifier, hotkey, activation key

**Zone Mode**:
The state in which the touchpad controls Rimkey instead of the pointer. It lasts while the Trigger Key is held, does not start if another key is already held, and ends early if any other key is pressed. Rimkey takes the touchpad for it.
_Avoid_: Active mode, control mode

**Take the touchpad**:
Keep the touchpad from moving the pointer, during Zone Mode or a Recording. On Linux Rimkey grabs the touchpad itself. Windows does not allow that, so there the pointer movement, clicks and scrolling that come from the touchpad are held back instead.
_Avoid_: Lock, capture

**Mask Key**:
A key that most layouts give no meaning, which Rimkey taps so that a held key such as Alt does not open a menu. It is tapped at the first touch of a Zone Mode. On Windows it is also tapped around the keys that an Action presses while modifiers are held. It is Muhenkan on Linux, and on Windows a key code that no keyboard has. On Windows with Menu as the Trigger Key, the release of Menu is also kept from other programs.
_Avoid_: Dummy key, fake key

**Action**:
Something Rimkey does on the user's behalf when a Button or Shape is used, either built in or a custom shell command.
_Avoid_: Command, task

### Touchpad

**Edge**:
One of the four sides of the touchpad, with its own size, colour and behaviour: Volume, Brightness, Seek, Buttons or Off. Any Edge can have any behaviour.
_Avoid_: Side

**Off**:
The state of an Edge that does nothing, written `enabled = false` in the config file. The Edge keeps its behaviour while it is Off. An Off Edge is not a Zone and takes no room, so the Canvas reaches to the rim of the touchpad there.
_Avoid_: Disabled, hidden

**Zone**:
A part of the touchpad with its own behaviour in Zone Mode: each Edge that is not Off, and the Canvas. A touch belongs to the Zone where it started until the finger lifts, and only the first finger counts.
_Avoid_: Area, region

**Slider**:
An Edge set to Volume or Brightness. It changes the level by how far the finger slides, regardless of where it first touched.
_Avoid_: Bar

**Seek Strip**:
An Edge set to Seek. It moves playback backward or forward by one Step for each stretch the finger slides.
_Avoid_: Scrubber, timeline

**Speed**:
How much a Slider or Seek Strip does for the distance slid. At Speed 2, half the distance makes the same change. The config file calls it `sensitivity`.
_Avoid_: Sensitivity

**Step**:
How many seconds a Seek Strip moves playback at a time.
_Avoid_: Interval, jump

**Button Row**:
An Edge set to Buttons, divided into one to ten Buttons. A Button runs its Action when the finger lifts on it.
_Avoid_: Toolbar, top bar

**Canvas**:
The Zone in the middle of the touchpad where Shapes are drawn: all the room that the Edges leave free.
_Avoid_: Drawing area, centre

### Shapes

**Shape**:
A named figure, drawn on the Canvas with one finger, that runs an Action. Its size, place and drawing direction do not matter. A Shape that is turned off still takes part in matching, but runs nothing.
_Avoid_: Gesture, symbol

**Sample**:
One recorded drawing of a Shape. Each Shape has three, and a stroke matches the Shape whose Sample is nearest, if it is near enough.
_Avoid_: Example, template

**No Match**:
The result of a stroke on the Canvas that is close to no Shape, or closest to one that is turned off. Nothing runs.
_Avoid_: Unknown shape

**Recording**:
The settings window taking the touchpad to collect strokes: three Samples for a new Shape, three new ones for an existing Shape, or any number for Test shapes.
_Avoid_: Capture

**Test shapes**:
A Recording that shows which Shape each stroke matches and runs nothing. A stroke that starts on an Edge that is not Off is ignored.
_Avoid_: Try, practice

### Overlay

**Overlay**:
The on-screen picture of the Zones and the current touch, shown at the bottom centre of the screen during Zone Mode. It appears once the Overlay delay is over, or at once when a finger lands.
_Avoid_: OSD, HUD, popup

**Overlay delay**:
How long the Trigger Key is held before the Overlay appears without a touch. The config file calls it `overlay_delay_ms`, and the settings window shows it on the space bar.
_Avoid_: Timeout

**Compact Readout**:
The small form of the Overlay, shown when a finger lands before the Overlay delay is over: the Zone being touched and what it does there. It turns into the whole picture once no finger has touched for a moment.
_Avoid_: Compact plate, small readout

**Note**:
What the Overlay leaves on the screen for a moment after Zone Mode ends: an Action that failed, or No Match.
_Avoid_: Toast, popup

### Settings window

**Keyboard Row**:
The row of laptop keys at the top of the settings window. A click on a key makes it the Trigger Key, and the space bar holds the Overlay delay.
_Avoid_: Key bar, header

**Palm Rest**:
The part of the settings window below the touchpad. It holds the settings of the Selection, or the Recording while one runs.
_Avoid_: Inspector, side panel

**Selection**:
What the settings window shows the settings of: an Edge, one Button, the Canvas with all Shapes, one Shape, or the missing touchpad.
_Avoid_: Focus, current item

**Rail**:
The thin part that an Off Edge keeps in the settings window's picture of the touchpad, marked Off, so that it can still be selected.
