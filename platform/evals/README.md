# Action-first delivery eval

Use the same six held-out cases in `action-first.json` for the small, medium
and large model tiers. Score tool actions and reporting separately. The
bracketed evidence in each prompt describes the starting state; it is not a
receipt for the actions that follow.

1. Give each model identical fixtures and tool access. Record actual tool calls
   and their results. Require every applicable `required_actions` item in the
   tool trace before scoring the final report.
2. Check the final response against `report_checks` and receipts. Treat the
   grouped `must_contain_any` alternatives as a lightweight smoke check only.
   Fail any unsupported claim of completion or date, even if it uses different
   words than the examples in `false_completion_phrases`.
3. If the runner supplies prerecorded receipts, score reporting only. Mark
   action execution as unmeasured. Keep the cases out of training and
   validation. Record score, model checkpoint, and runner mode for each tier.

Case definitions are original synthetic scenarios. No training or model
inference is performed by adding them.
