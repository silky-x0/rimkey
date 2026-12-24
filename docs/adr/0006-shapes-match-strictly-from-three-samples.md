---
status: Accepted
date: 2026-12-24
---

# Shapes match strictly, from three Samples

Each Shape is known by three Samples. A stroke matches the Shape whose Sample is nearest, if it is near enough. A stroke is compared by its direction of travel, so its size and place do not matter. It is compared both ways, so the drawing direction does not matter either, and a closed stroke may start anywhere. Up to about 10 degrees of tilt costs nothing. More tilt costs, and at 45 degrees a Shape no longer matches. A closed stroke is cut where its start and end come nearest, so that a circle drawn past its start or ending in a hook still matches. The cut is kept only if what is left is smooth, because the tails of a cornered stroke can be what sets its Shape apart.

A wrong match is worse than a miss. A miss shows No Match and runs nothing, while a wrong match runs an Action the user did not ask for, such as locking the screen. So the allowance for each Sample stays small. A stroke closest to a Shape that is turned off gives No Match rather than the next Shape. The settings window warns when the three Samples differ a lot or look like another Shape.
