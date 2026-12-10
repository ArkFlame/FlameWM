# V13 queue
P0 OPEN. R01-R30 lanes per handoff. Status below.
- 0.2.44 (570331db0) building; async fence + pacing hold default OFF.
- READY: R02 first-bad bisect via git ancestry a357d323a..HEAD on drm/*, frame_pacing, redraw, handlers; R05 same-frame submit on fence ready; R08 wake ownership audit; R12 pageflip stall window; R16 scene-cache false no-damage; R21-R23 fake-KMS tests.
