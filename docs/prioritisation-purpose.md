# Purpose of the PKB Prioritisation Engine

The prioritisation engine is a decision-support accommodation for human attention and working memory: managing cognitive load and ADHD overwhelm when candidate work is infinite and time is finite.

It is **not** a means of ordering automated agent dispatch, and the execution order of routine tasks matters little to the user.

## Design Goals

- **Track complexity beyond working memory**: Keep track of complexity that cannot be held in one's head at once.
- **Support strategic planning**: Surface synergies between pieces of work and favour tasks that open further opportunities.
- **Value of information**: Find out, cheaply, what is most likely to help.
- **Effectual optionality**: Stay positioned for many futures, react to opportunities as they emerge, and fail fast and cheap to rule options out.

## Related Specifications

- Standing rules for populating the graph and keeping pricing and value decisions with the user live in [`specs/pkb-rules.md`](../specs/pkb-rules.md) (§6).
- The flow calculation, edge model, and canonical queue ordering (`display_cmp`) are specified in [`specs/flow-rule.md`](../specs/flow-rule.md) and [`specs/ranking.md`](../specs/ranking.md).
