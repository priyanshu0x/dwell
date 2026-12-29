# Dwell privacy policy

Effective 29 December 2026

This policy covers the Dwell desktop dashboard, including the Microsoft Store edition from NxtBigByte. Dwell works without a Dwell account. The built-in dashboard has no advertising or analytics service. Dwell does not sell personal information or upload your dashboard to a publisher-operated server.

## What happens on your device

- **Dashboard and idle detection.** Dwell reads the local clock, time zone, display information, time since your last input and session or full-screen status to decide when and where to show the dashboard. Idle detection does not record what you type or capture your screen.
- **Tasks, calendar and focus.** Dwell saves your preferences, layouts, local tasks, timer state and recent focus history. It caches weather, calendar and synced task data so the dashboard can show the last available information while offline.
- **Now Playing.** When a media widget is active, Dwell asks the operating system for player information, playback position, media titles, artist, artwork and volume. Dwell uses this information to display the player and carry out your controls. On Linux, Dwell may fetch a cover from the HTTPS address supplied by the player. The built-in widget processes the image in memory.
- **Troubleshooting.** Dwell keeps local recovery data and diagnostic logs. These may contain file paths, widget identifiers and error details. Dwell does not automatically send its crash logs to the publisher.

The dashboard can appear when you step away. Anyone who can see your display may be able to read the information you choose to show. Dwell does not replace the operating system's lock screen.

## When information leaves your device

The services below receive requests directly from your device. As with other internet connections, a service can receive your IP address and request metadata. Its own privacy practices apply.

- **Weather.** If you enter a city, Dwell sends the place name to Open-Meteo for a location lookup and the resulting coordinates for a forecast. If that service fails, Dwell can send the city name to wttr.in. Clear the city in Settings to turn off weather requests.
- **Todoist.** If you connect Todoist, Dwell sends your authorization token and sync requests to Todoist. Task edits, completion and deletion requests go to your Todoist account. Choose local tasks to stop syncing. You can also revoke the token at Todoist.
- **Calendar.** If you add a calendar feed, Dwell requests the private feed URL from your calendar provider over HTTPS. Disable the calendar or remove the link to stop these requests. You can revoke or replace the link with your provider.
- **Software distribution.** Microsoft handles distribution and updates of the Microsoft Store edition. Standalone builds can contact GitHub to check for and download releases. Automatic checks for those builds can be changed in Settings.
- **Optional widgets.** If you install a third-party widget, the download host receives the request. Widgets you authorize may access local information, use credentials you supply, run programs or communicate with outside services. Review their permissions and the developer's policies. Remove widgets you no longer want to use.

## Storage, retention and your choices

Dwell uses your operating system's user profile for its data. Standalone builds use `%APPDATA%\Dwell` on Windows and `$XDG_CONFIG_HOME/dwell` or `~/.config/dwell` on Linux by default. Windows may store a packaged app's files in its private app data area. If you previously used an earlier edition of Dwell, the app may import your existing local settings and tasks on first use.

Dwell uses Windows Credential Manager or the Linux Secret Service for saved widget secrets, private feed links and API tokens entered in the app. Other local files, including caches, are not separately encrypted by Dwell. Protect your user account and any backups.

You can review or change your information in Settings, the task editor and the local data files. Completed focus rounds are kept for 30 days. Other local information can remain until it is replaced or removed. Disconnecting a service can leave cached data on your device. To clear it, quit Dwell and remove the corresponding cache files. For full removal, also delete any remaining Dwell data folders and Dwell credentials from your operating system's credential store. Uninstalling the standalone executable alone preserves your data.

Removing local data does not delete records held by external services. Use those services' own controls to review or delete their copies. See the [user guide](https://github.com/priyanshu0x/dwell/blob/main/docs/guide.md) for file locations and configuration.

## Contact and changes

For privacy questions or to request help accessing or deleting your information, contact the maintainers through [Dwell support](https://github.com/priyanshu0x/dwell/issues). Issues are public. Do not post credentials, private calendar links, personal tasks, unredacted logs or other private information.

Changes to this policy will appear on this page with a revised effective date.
