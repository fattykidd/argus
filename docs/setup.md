# Set up Briareos

You install two things: the **agent** on each Linux PC, and the **driver** once on your Remote. Nothing has to be built.

1. [Before you start](#1-before-you-start)
2. [Install the agent on the PC](#2-install-the-agent-on-the-pc)
3. [Turn on the extension (GNOME and Cinnamon)](#3-turn-on-the-extension-gnome-and-cinnamon)
4. [Install the driver on the Remote](#4-install-the-driver-on-the-remote)
5. [Connect the PC](#5-connect-the-pc)
6. [Make a page](#6-make-a-page)

After that: [changing something](#change-something-later), [updating](#update), [when it doesn't work](#when-it-doesnt-work) and
[removing it](#remove-it).

## 1. Before you start

You need:

- A Linux PC with systemd and an Intel or AMD processor (x86_64), on the same network as the Remote.
- An account on that PC that can use `sudo`.
- The **IP address of the Remote**: on the Remote, **Settings > Wi-Fi**.
- The **IP address of the PC**: run `hostname -I`. It's usually the first one.

Give both a fixed address in your router, often called a DHCP reservation. Otherwise they may lose each other
when an address changes.

Download these from the [latest release](https://github.com/fattykidd/uc-intg-briareos/releases/latest):

| File | For |
|---|---|
| `briareos-agent-…-x86_64.tar.gz` | The PC |
| `briareos-…-aarch64.tar.gz` | The Remote. Don't unpack this one |
| `SHA256SUMS` | Checking the downloads, if you like |

To check them, run this in the folder with the downloads. It should say `OK` for each:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

## 2. Install the agent on the PC

Open a terminal in the folder with the download. On a PC with a desktop, do this from your own account with `sudo`, not
logged in as root, because the apps are opened as you.

```bash
tar -xzf briareos-agent-*-x86_64.tar.gz
cd briareos-agent-*/
sudo ./install.sh
```

It asks what your Remote may do. **Up and down** move, **space** ticks, **Enter** goes on. Questions that don't fit your PC are
skipped, and you can change every answer later.

| Question | Good to know |
|---|---|
| The Remote's IP address | Only the addresses you enter here get an answer |
| What may they do with this PC's power? | Restart and power off always need a second press |
| Which containers may they control? | Only with Docker |
| Which of these may only be restarted, never stopped? | For what your network depends on, such as AdGuard or Pi-hole |
| Which of these may they update? | Only with [What's Up Docker](../README.md#updating-containers) |
| Which apps may they open? | Type to search |
| May they use the arrow keys, Enter, Tab and a few more? | Only in the apps you picked, never in a terminal |
| In which ones may they type, too? | Leave it off for programming tools |
| May they use the mouse? | For the trackpad. Clicks only work in the apps you picked |

> 📷 **Screenshot 1** (`images/setup-questions.png`): the terminal with the list of apps, a few of them ticked.

At the end it shows the **token** and the **fingerprint**. Copy both now: the token isn't shown again. Keep it to yourself, like a
password.

> 📷 **Screenshot 2** (`images/setup-token.png`): the end of the install, with the token and the fingerprint covered.

### If the PC has a firewall

Let your Remote through, with its own address instead of `192.168.1.20`.

Fedora, Red Hat and others with firewalld:

```bash
sudo firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="192.168.1.20" port port="9180" protocol="tcp" accept'
sudo firewall-cmd --reload
```

Ubuntu, Mint and others with ufw:

```bash
sudo ufw allow from 192.168.1.20 to any port 9180 proto tcp
```

Never open this port to the internet.

## 3. Turn on the extension (GNOME and Cinnamon)

Skip this if you didn't pick any apps. KDE Plasma doesn't need it.

**GNOME:** log out and back in, then run this without sudo:

```bash
gnome-extensions enable briareos@fattykidd.github.io
```

**Cinnamon:** open **System Settings > Extensions**, select **Briareos**, and turn it on.

> 📷 **Screenshot 3** (`images/setup-extension.png`): Briareos turned on in Cinnamon's Extensions.

## 4. Install the driver on the Remote

1. Open the Remote's web configurator in your browser.
2. Go to **Integrations > Add new > Install custom**.
3. Choose `briareos-…-aarch64.tar.gz`, the way you downloaded it.

> 📷 **Screenshot 4** (`images/setup-driver.png`): Briareos in the list of integrations.

## 5. Connect the PC

Leave the PC on, and start the setup of Briareos.

1. Enter the PC's **IP address**, the **token** and the **fingerprint**.
2. Choose its **name** on the Remote.
3. Tick the **containers** and **apps** you want on the Remote, if you allowed any.
4. If you have **Beszel**, enter its address and login to see temperatures, drives and more.
   [How to make that account](../README.md#readings-from-beszel). No Beszel? Leave the address empty.

> 📷 **Screenshot 5** (`images/setup-connect.png`): the page with the address, with the token and the fingerprint covered.

> 📷 **Screenshot 6** (`images/setup-apps.png`): the page where you tick the apps.

For another PC, install the agent there too, and run the setup again. Every PC has its own token.

## 6. Make a page

Add what you like from Briareos to a page on the Remote:

| Add | You get |
|---|---|
| **Status** | Whether the PC is on, and for how long |
| **Power on**, **Sleep**, **Restart**, **Power off** | A button for each |
| **Apps** | A screen with your apps, and keys if you allowed them |
| **Trackpad** | The mouse, on a Remote with firmware 2.14 or newer |
| A container or a reading | Its state, or its figure |

Put the **status** on the same page as the buttons. That's where it says **Press again to restart**.

> 📷 **Screenshot 7** (`images/setup-page.png`): a finished page with the status, buttons and readings.

> 📷 **Screenshot 8** (`images/setup-trackpad.png`): the trackpad.

**Power on** uses Wake-on-LAN. Turn that on in the PC's BIOS and in its network settings, and try it once while you're near the PC.

## Change something later

Run this on the PC, then run the setup of the driver again so the Remote knows about it:

```bash
sudo /usr/local/bin/briareos-agent configure
```

If you allowed keys or typing afterwards, remove the apps screen from the Remote and add it again to get the new pages.

Lost the token? Make a new one, and enter it in the setup of the driver. The old one stops working:

```bash
sudo -u briareos /usr/local/bin/briareos-agent setup
sudo systemctl restart briareos-agent
```

## Update

Download the new release, unpack the agent, and run `sudo ./install.sh` again. It keeps your settings and the token. On
GNOME, log out and back in afterwards. Install the new driver on the Remote as in [step 4](#4-install-the-driver-on-the-remote).

## When it doesn't work

| The Remote says | Try this |
|---|---|
| No answer | Is the PC on, and is the address right? Check the [firewall](#if-the-pc-has-a-firewall), and `systemctl status briareos-agent` on the PC |
| This Remote isn't allowed | Run `configure` on the PC, and add the Remote's address. It may have changed |
| It refused the token | Copy it again without spaces, or make a [new one](#change-something-later) |
| Its fingerprint is a different one | Copy it again. If you didn't change anything, check that the address is really that PC |

Apps open, but don't come to the front? Then the [extension](#3-turn-on-the-extension-gnome-and-cinnamon) is off, or you haven't
logged out yet. Not every desktop can do it: [which ones can](../README.md#opening-apps).

The log on the PC says what was pressed and what was refused, and why:

```bash
sudo journalctl -u briareos-agent -u briareos-containers --since today
```

Still stuck? [Open an issue](https://github.com/fattykidd/uc-intg-briareos/issues) with your distribution and desktop.
Leave out the token.

## Remove it

Remove Briareos from the Remote in the web configurator. Then, on the PC:

```bash
systemctl --user disable --now briareos-apps
sudo systemctl disable --now briareos-agent briareos-containers
sudo rm -f /usr/local/bin/briareos-agent /usr/local/share/applications/briareos-agent.desktop
sudo rm -f /etc/systemd/system/briareos-agent.service /etc/systemd/system/briareos-containers.service
sudo rm -f /etc/systemd/user/briareos-apps.service /etc/tmpfiles.d/briareos-apps.conf /etc/polkit-1/rules.d/50-briareos.rules
sudo rm -rf /etc/briareos /var/lib/briareos
sudo rm -rf /usr/share/gnome-shell/extensions/briareos@fattykidd.github.io /usr/share/cinnamon/extensions/briareos@fattykidd.github.io
sudo systemctl daemon-reload
sudo userdel briareos
```

If you opened the firewall, remove that rule too.
