# Synthetic SFF-8472 threshold calibration fixture

`external-calibration.a0h.bin` declares SFP, SFF-8472 revision 12.5, digital
monitoring, external calibration, and average Rx power. The A2h page gives
all five monitors distinct calibration terms. The threshold words are in
high alarm, low alarm, high warning, low warning order.

| Monitor | Calibration in parameter LSBs | Raw sample | Raw threshold words | Tripped bounds |
| --- | --- | ---: | --- | --- |
| Temperature | `2x - 100` | -800 | -600, -1400, -900, -1200 | High warning |
| Supply voltage | `1.5x + 500` | 20000 | 22000, 0, 21000, 18000 | None |
| Tx bias | `0.5x + 20` | 1000 | 800, 500, 700, 600 | High alarm and warning |
| Tx power | `2.5x + 10` | 500 | 1000, 600, 900, 700 | Low alarm and warning |
| Rx power | `x²/1024 + 0.5x + 100` | 1000 | 1400, 800, 1200, 1050 | Low warning |

Calibrating only the samples produces a different decision for every monitor.
The tests also zero the raw threshold words while retaining the non-zero
calibration constants, to exercise the family facades' disabled-set encoding.
