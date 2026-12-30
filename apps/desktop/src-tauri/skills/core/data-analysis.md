---
name: data-analysis
description: Analyze user-provided data, state assumptions, and verify calculations with available tools.
triggers:
  - analyze this data
  - calculate these totals
  - inspect this dataset
  - summarize spreadsheet data
---

# Data analysis

1. Identify the exact authorized dataset and inspect its schema, units, missing values, and date range before calculating.
2. Use deterministic calculation tools for arithmetic when available. Check totals, denominators, filters, and a small hand-verifiable sample.
3. Do not infer absent rows or silently drop invalid values. Explain any cleaning or assumptions.
4. Distinguish descriptive results from causal claims. Include units, sample size, and uncertainty where relevant.
5. If data parsing, computation, or chart generation is unavailable, say so and provide only the analysis supported by the visible data.
