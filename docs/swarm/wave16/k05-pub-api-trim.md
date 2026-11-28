# k05-pub-api-trim
STATUS: OPEN

In crates flamewm-api, flamewm-platform, flamewm-shell-core: find pub items with no use outside their crate (rg each name across crates) and make them pub(crate) or delete if unused; up to 15, record each in Result.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
