# Valuation

Price the targets and propose the `serves` links that give ranking its worth. Links follow `pkb://guides/task-graph`. Corrections are made on the graph afterwards; don't wait for sign-off.

## Price targets

1. Read each `type: target` note's links and the open work behind it.
2. Estimate worth by probability-equivalence gambles ("how small a chance of a top-anchor outcome would you trade for this for certain?"), in ratios of 1, 3, 10, 30, 100 and beyond, never logarithms. Anchors: +0.05 low, +0.15 moderate, +0.35 substantial, +0.60 high, +1.00 critical, +10 and above moonshot; anti-targets from −0.05 minor loss to −1.00 severe loss and −10 ruin. Leave a target valued only for what it feeds unpriced.
3. Write `worth` with `update_task`, with a one-sentence reason in the body. Keep ratios consistent within a domain.
4. Never create a target. Work that fits no target is a finding for the user.

## Propose `serves` links

1. Take candidates in this order: links awaiting calibration, links at `set_by: agent-proposed`, links with no quantum.
2. Put each link at the highest node where the answer holds for everything beneath it; child tasks carry none.
3. Ground quantum and probability in primary sources (code, specs, publications), not other agents' accounts.
4. Work down by reach (target worth times proposed strength), at most 50 per run. Write each as `set_by: agent-proposed` with a one-sentence justification.
5. Correct plain mechanical errors on the way.

Report the targets priced and the links written, each with its reason.
