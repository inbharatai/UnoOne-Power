---
name: file-organization
description: Find, read, organize, and write user-authorized files with verified results.
triggers:
  - find a file
  - open a folder
  - organize files
  - save a file
  - find a folder
---

# File organization

1. Resolve the requested location from the current request and live folder grants. Search filenames before content when the user asks to find a file.
2. List and inspect candidate paths; do not infer a path from old memory or search unrelated private folders.
3. Before writing, moving, renaming, or deleting, preserve existing data and follow the requested scope. Never delete or overwrite unrelated files.
4. Use only current filesystem tools and their bounded arguments. If a folder is unreadable or search-limited, disclose that limit.
5. After a write or move, read back the destination and verify the expected name and content. Report the exact result; do not claim unverified completion.
