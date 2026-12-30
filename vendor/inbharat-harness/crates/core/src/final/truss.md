# Truss — measure roles
Added `measure_roles::resolve(&str) -> Option<String>`; parent owns dispatch. A directed rate binds one available amount to a requested dimension. Explicit full, needed and remainder goals select floor, ceiling and modulo for capacity; other results require exact division. Compatible metric and duration units normalize to integer bases. Closed clauses reject digits, unmatched material, compound quantities and incompatible dimensions. Restricted to positive English number words through 99, single-token nouns and punctuation-separated clauses. No benchmark data accessed.

Standalone `rustc --edition 2021 --test measure_roles.rs` passed both tests (6 positive and 8 abstention cases). No integration build run.
