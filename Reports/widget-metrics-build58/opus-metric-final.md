**Verdict: tradeoff acceptable, no material blocker.**

Immutable Czech wire keys are fine as long as they're treated purely as persistence IDs: never compare against localized display strings, keep the resolver's alias table (Czech + English + legacy rawValues) as the single decode path, and add a unit test pinning each key so nobody "fixes" the diacritics. Normalize Unicode (NFC) before matching; "Přehled"/"jádra" can arrive NFD from some input paths.

Minor residual risks (not blockers):
- Unknown/garbage string → `nil` must render an explicit "Choose metric" state, not a blank widget.
- Confirm the migration of old AppEnum configs on a real device upgrade, not just a fresh install.
- Document that the Top30 label means a 30-second window *at snapshot time*, so the UI copy doesn't imply live refresh.

Diagnostics gating and snapshot semantics: correct as stated.