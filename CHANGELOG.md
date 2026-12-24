# ccmp 0.1.1

- From this release on, a ccmp release also carries the wild-cc link driver (`wild-cc-v<version>`) and its real-link test
  (`test-wild-cc-v<version>.sh`). A change of wild-cc is a ccmp release.
- Copies that are written to later get blocks of their own (no shared blocks on a copy-on-write file system).
