# Publish your own packages

[canopa-tools](../README.md)

[templates/publisher](../templates/publisher) is a starting point for your own
repository of CPS packages. GitHub checks every change without any keys. A
machine of yours, which holds the keys, builds the packages, signs them, and
uploads a mirror to any static hosting.

## Set it up

1. Copy the template into a new Git repository, and write your publisher name
   in `repo.kdl`. Fill in the two tool commits in
   `.github/workflows/publish.yml`.

2. On the publishing machine, install `cps`, `canopa-tools`, and Bubblewrap.
   Choose a private directory outside the checkout and create your keys:

   ```sh
   export CPS_PUBLISHER_HOME=/var/lib/cps-publisher
   ./publish.sh setup example
   ```

   Move `workspace/offline` to offline storage, as the command says. Back up the
   rest of the directory.

3. For each publisher your recipes build against, create
   `upstreams/NAME` in that directory with three files: `url`, holding the
   address of its mirror, and its `tuf-root.json` and `trust-root.json`, which
   you should receive over a trusted channel.

4. Add recipes under `recipes/CATEGORY/NAME`. CPS's
   [maintainer guides](https://github.com/kevinard/cps/blob/main/docs/maintainer/README.md)
   explain how to write one.

## Publish

`CPS_UPLOAD` is the command that copies a directory to your hosting. It must
not delete files that are missing from that directory.

```sh
export CPS_UPLOAD='rclone copy {} remote:packages/example'
./publish.sh publish
```

Clients reject a mirror whose timestamp is over a week old, so run
`./publish.sh refresh` every day.

The workflow does both once the machine is registered as a GitHub runner with
the label `cps-publisher` and the repository variables `CPS_PUBLISHER_HOME` and
`CPS_UPLOAD` are set.

> **Warning:** Recipes run code, and this machine can sign packages. Keep its
> runner in a private repository, or require approval for every outside
> contributor's workflow run, and review recipes before merging them. GitHub
> lets a pull request to a public repository change the workflow to target your
> runner.

## Tell your users

Users need the mirror's address, `workspace/tuf-root.json`, and
`cache/rolling/repo/trust/1.json`. They add you with
[`cps publisher add`](https://github.com/kevinard/cps/blob/main/docs/client/publishers.md).
