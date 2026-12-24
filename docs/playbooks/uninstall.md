# Uninstall

These steps remove the Swift app and its local data. Remove saved sign-ins
before deleting the app.

1. **Remove saved Claude seats.** In the Swift panel, press **Forget** or
   turn off **Remember Claude seats**. This removes `Tower-seats-v2` bundles
   and individual `Tower-seat-*` items. Check for errors. The Rust app has
   no Remember switch and its Forget operation leaves Swift bundles intact.
   Check the Keychain items below even if you already used Forget.
2. **Stop start at login.**

   ```bash
   tower login-item off
   ```

3. **Quit** from the panel.
4. **Remove the app, its data, its settings and the CLI link.**

   ```bash
   rm -rf ~/Applications/Tower.app
   rm -rf ~/Library/Application\ Support/Tower
   defaults delete ai.yonyon.tower
   rm -f ~/.local/bin/tower
   ```

5. **Optional.** Tower mirrors its readings to `~/.claude/quota-cache.json` for
   hooks that read it. Delete that file if nothing else of yours uses it. Remove
   the `tower` entry from any agent MCP config you added
   ([MCP playbook](mcp.md)).

Upgraded from a build before v0.1? Also remove the old id:

```bash
rm -rf ~/Library/Application\ Support/HQClaudeLimits
defaults delete ai.yonatan-hq.claude-limits
```

## Check for remaining sign-ins

In Keychain Access, check the login Keychain for each of the following.
Delete only the Tower items you want to remove. If another Tower installation
uses them, it will lose access too.

- `Tower-seat-` finds individual Claude seat items.
- `Tower-seats-v2` finds Swift bundles. The first search misses these.
- `ai.yonyon.tower.cursor-signin` is Tower’s own Cursor sign-in. Claude
  seat removal leaves it in place.

Leave Claude Code’s active login and the Cursor app’s own sign-in alone.
