---
status: Accepted
date: 2026-12-24
---

# Shapes match strictly, from three Samples

Each Shape is known by three Samples, and a stroke matches the Shape whose closest Sample it is near enough to. A stroke is compared by its direction of travel, so its size and place do not matter, and it is compared both ways, so the drawing direction does not matter either; a closed stroke may start anywhere. Rotation beyond about 10 degrees does matter. A closed stroke is cut where its start and end come nearest, so that a circle drawn past its start or ending in a hook still matches; the cut is kept only if what is left is smooth, because the tails of a cornered stroke can be what sets its Shape apart.

A wrong match is worse than a miss: a miss shows No Match and runs nothing, while a wrong match runs an Action the user did not ask for, such as locking the screen. So the allowance for each Sample stays small, a stroke closest to a Shape that is turned off gives No Match rather than the next Shape, and the settings window warns when the three Samples differ a lot or look like another Shape.
