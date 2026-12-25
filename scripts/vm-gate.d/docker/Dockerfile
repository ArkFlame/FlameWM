# FlameWM VM gate guest image: Ubuntu 24.04 userland that mirrors a desktop install able to run the flamewm .deb
# (jammy-built; its Depends are satisfied on noble). Built once; run.sh extracts it into root.img.
FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
RUN userdel -r ubuntu 2>/dev/null; printf '#!/bin/sh\nexit 101\n' > /usr/sbin/policy-rc.d && chmod +x /usr/sbin/policy-rc.d \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
    linux-image-virtual initramfs-tools systemd systemd-sysv udev kmod dbus dbus-user-session dbus-daemon \
    libpam-systemd libpam-runtime libpam-modules libpam0g polkitd seatd libseat1 \
    libc6 libgcc-s1 libx11-6 libxi6 libxkbcommon0 libdbus-1-3 libpulse0 libxft2 libfontconfig1 fontconfig \
    libgbm1 libdrm2 libdrm-tests libinput10 libudev1 libegl1 libgles2 libegl-mesa0 libgl1-mesa-dri \
    libwayland-server0 libwayland-client0 libwayland-egl1 python3 xwayland xclip xdg-utils shared-mime-info \
    xkb-data hicolor-icon-theme adwaita-icon-theme breeze-icon-theme fonts-dejavu-core fonts-liberation \
    fonts-noto-core fonts-noto-color-emoji libxcursor1 libxext6 libxrender1 libxcomposite1 libxdamage1 \
    libx11-xcb1 libnotify-bin dunst x11-utils xdg-desktop-portal xdg-desktop-portal-gtk \
    e2fsprogs util-linux procps inotify-tools bash-completion less ca-certificates \
 && apt-get clean && rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/*.deb \
 && useradd -m -u 1000 -s /bin/bash flame \
 && usermod -aG video,render,input,audio,plugdev flame \
 && echo 'root:vmgate' | chpasswd \
 && systemctl mask getty@tty1.service \
 && rm -f /usr/sbin/policy-rc.d
COPY guest/vmgate-guest-run /usr/local/sbin/vmgate-guest-run
COPY guest/vmgate-guest.service guest/vmgate-session.service /etc/systemd/system/
RUN chmod 755 /usr/local/sbin/vmgate-guest-run && (getent group seat >/dev/null || groupadd seat) && usermod -aG seat flame \
 && mkdir -p /mnt/vmgate-in /mnt/vmgate-out && systemctl enable seatd.service vmgate-guest.service \
 && rm -f /usr/sbin/policy-rc.d
