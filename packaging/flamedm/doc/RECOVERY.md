# FlameDM recovery: getting a text login when the graphical login fails

Installed copy: `/usr/share/doc/flamedm/RECOVERY.md`. The login screen is FlameGreet, run by the distro greetd.

## 1. Text login (almost always enough)

- The distro greetd owns VT7 (its own unit conflicts with `getty@tty7` only). Text logins on VT1 to VT6 are unaffected.
- Press **Ctrl+Alt+F2** (F1 to F6 also work). A text login prompt is there at all times.
- Log in as an administrator and go to section 2.

If Ctrl+Alt+F2 shows nothing, the system may still be booting or the keyboard may need a
different layout. Try a few seconds later, then reboot with the power button and
follow section 3.

## 2. Switch back to SDDM for the next boot

Run as root from the text login:

```sh
flamedm-switch status        # shows what starts at the next boot
flamedm-switch revert        # SDDM starts at the next boot
reboot
```

`revert` never stops the running display manager. It only changes which unit starts at
the next boot. The session you are in is not interrupted.

Without `flamedm-switch` (for example, the package is broken), use this order. The
order matters: disable first, then enable, because both units claim `display-manager.service`.

```sh
systemctl disable greetd.service
systemctl enable sddm.service
cp /var/lib/flamedm/greetd-config.toml.distro /etc/greetd/config.toml   # if present: the distro greetd config
echo /usr/bin/sddm > /etc/X11/default-display-manager
reboot
```

Do not use `systemctl stop display-manager` or `systemctl restart greetd` to fix a problem
during a working session. Both end that session.

## 3. Boot without any login screen

If no text login is reachable, boot once with a different target:

1. At the boot menu, edit the kernel command line (GRUB: press `e`).
2. Append `systemd.unit=multi-user.target` to the `linux` line and boot (Ctrl+X or F10).
   No display manager starts. You get a text login on tty1.
3. Run section 2 (`flamedm-switch revert`, then `reboot`). Remove the kernel option afterwards.

For a rescue shell instead, use `systemd.unit=rescue.target` (it asks for the root password).

## 4. Reading the logs

```sh
journalctl -u greetd -b            # greetd and FlameGreet, this boot
journalctl -u flamedm-fallback -b  # did the fallback run, and what did it start
cat /run/flamedm/fallback.done     # present when the fallback already ran this boot
```

## 5. What happens automatically

- If FlameGreet fails 5 times within 5 minutes, systemd marks greetd as failed and starts
  `flamedm-fallback`. That starts SDDM for this boot, or a text login on tty1 if SDDM does
  not start. The switch setting (`flamedm-switch status`) does not change. The next boot tries
  FlameDM first again. Run `flamedm-switch revert` to make SDDM the default.
- Installs never change the display manager without an answer to the debconf question.
  In a non-interactive install (`DEBIAN_FRONTEND=noninteractive`) nothing changes.

## 6. Last resort

Boot a live USB, mount the system root, and run section 2 inside it:

```sh
mount /dev/<root-partition> /mnt
mount --bind /dev /mnt/dev; mount --bind /proc /mnt/proc; mount --bind /sys /mnt/sys
chroot /mnt /bin/sh -c 'flamedm-switch revert'
```

Then reboot and remove the live USB. If `flamedm-switch` is missing, use the manual commands
from section 2 inside the chroot.
