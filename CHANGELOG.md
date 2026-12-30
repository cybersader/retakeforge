# Changelog

All notable changes to **RetakeForge** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Replay remembers which hints you have used or had time to read. To see them again, choose "Show the hints again" in the Back menu or under the three dots on the start screen.

### Changed
- **Rewind goes back some seconds:** Until now Rewind left out the whole Take, and the setting for the seconds did nothing. Now the part before stays in the video. The last seconds become a row of their own, marked "OUT", and recording goes on behind it. The button shows the number of seconds, and you can change it in Settings under Buffer. A cut is only possible at a keyframe, so Rewind can leave out up to one keyframe interval more, and the new part begins with the next keyframe. To go further back, press again within two seconds. Rewind does not go past a pause or into another Take. If the Take is shorter than the seconds, it begins again. For about five seconds, a line beside Export says how much was left out, for example "Left out: 11 seconds". Nothing is deleted: after you stop the stream, Undo puts the seconds back, together with everything you recorded since.
- The setting "Rewind keeps footage" is gone from the settings. It had no effect on this page.
- Takes that Rewind left out are called "Left out" instead of "Abandoned".

### Fixed
- **Older recordings play again on Fedora and other Linux systems:** Projects recorded in alpha.18 or earlier stored each group of pictures without the time of its last picture, so the player placed the next group slightly on top of it. On Fedora, the picture froze after the first second while the sound and scrubber kept moving, and jumping in the scrubber bar stayed stuck on that picture. Preview, scrubbing, the assembled preview and Library now use the real length of each group, matching the export, and markers on older projects sit on the same picture as the exported chapters.
- **Sound stays with the picture after many cuts:** At every cut, an exported video had a tiny gap in its sound or held a picture a little longer. Programs that play the sound without looking at such gaps drifted apart from the picture, by up to about 0.2 seconds after 100 cuts. Now pictures and sound both run through without a gap, and sound is never more than about a hundredth of a second away from its picture, however many cuts there are. This works for older recordings too: export the project again. The video and the recorded sound are still copied as they are.
- **A Take that has played to its end stays there:** On Linux, the picture sometimes jumped from the end back to about one second, and a marker went there too. Now the last picture stays, and a marker belongs to the end. Play begins from the start again.
- **No extra Take at the end of a recording:** With keyframes several seconds apart, a short last part became a Take of its own when you stopped the stream. It now belongs to the Take that you were recording. If nothing arrives for more than about three seconds, a new Take still begins.
- **Help offers only keys that work:** The key L for labels is no longer in the list, because labels are not available yet. If you open Help from the menu, it says that Esc or a click closes it. The message for Undo and Redo during a recording now names both.
- **One press of a key is one action:** A key that was held down on the recording page ran its action again and again, so one long press on Retry or New Take could do more than you wanted.
- **A transcript belongs to its footage:** If Rewind or Undo changes the length of a Take, RetakeForge says that the transcript is from before, and no longer shows the old words as ready.
- **Undo keeps every recorded second in its place:** Undo and Redo around New Segment, New Take, Discard and deleted Takes could leave out a second that was recorded meanwhile, or go on in the wrong Take.
- **A click on the action bar always counts:** While you recorded, the buttons were built anew about every second. If that happened between pressing and releasing the mouse, the click was lost.
- **The live picture can stay in the corner for a long practice:** On Linux, the live picture in the corner of Replay disappeared for a moment about 50 times an hour, and Replay needed about 40 MB more memory every hour. Now it stays, and in tests of 50 minutes the memory hardly grew.
- **The live preview keeps its picture at every window size:** If you made the window small, for example 800 by 500, the preview turned black until the window was larger again. The recording was right. Now the picture stays while you change the size, and goes on at once.
- **Back to live always works while a Take opens:** "Cancel" in the middle of the picture disappeared when the Take began to play, so a click could come too late. In Capture, "PREVIEW ESC ✕" at the top left now is the way back. It stays at its place while a Take loads and plays. Escape works as before.
- **The end of a Take is no fault:** On Linux, RetakeForge took the normal end of a Take for a recording that had changed, and noted that in its log.
- **Good and Discard act on the Take you see:** If you pressed X while the third part was recording, the second part left the video. Good, Discard, Marker and Chapter now act on the Take that you opened, or else on the one that is recording. If there is none, a short sentence says so. Discard while recording takes out the current Take so far, and recording goes on in a new one.
- **Markers and chapters sit on the right picture:** While you record, a marker now belongs to the picture that arrives when you press the key. In an opened Take it is the place of its player. Before, it could land in another Take, at 35 percent of its length.
- **A Take from before a crash plays again:** After a crash or a power cut, a short Take could be exported, but not played. That works now for new recordings. For older ones RetakeForge cannot be sure about the video settings and says so. The export uses the settings that fit best and warns you.
- **Old recordings of a project are kept:** After a crash, the clean-up at the start could delete a recording that a project still needs.
- **The keys of Capture work only there:** X, G, M, C, T, R and N also acted on the hidden recording while Cull, Review or Export was open. Hotkeys that you made global still work everywhere.
- **The end of a mistake is not kept:** After Discard, OBS still finishes the part between two keyframes. If you stop right then, that short rest is discarded too, and you can see it in the list. A Discard of an earlier Take changes no other Take. After Discard, recording also stays in its Segment when you had moved that Segment.
- **The note of a Take is saved:** The Note field in Capture forgot what you typed. The text now stays with the Take, and Undo works for it.
- **"Delete?" waits for your answer:** The question and the keyboard focus used to disappear while the list was refreshed. They now stay in their row.
- An opened Take stays the same one after Undo, and it closes when you go to another page.
- Redo says why it does not work while you record. After an export you see the name of the file and its length.
- **The live preview shows the video at every start:** On Linux, the preview in Capture often stayed black, at the first start, after a restart of OBS and for a whole recording, although the recording was right. It now shows the first video that arrives, and it moves smoothly instead of a few pictures every second. For that it runs further behind OBS, two to three seconds with a keyframe every second, and about one more keyframe interval if they are farther apart. If it gets stuck, it starts again by itself. If that does not help, a line says "Video is arriving. The preview cannot show it." The recording is not touched by any of this.
- **An older Take no longer blocks the page:** On Linux, the page could freeze while a Take was loading, and then Escape, Discard, Undo and Export did nothing. If a Take shows no picture, "Loading" now ends after about 10 seconds with a message and "Retry".
- **OBS with another picture size:** If OBS came back with another size or encoder while RetakeForge was open, the preview and the small pictures of the new video used the settings of the old one. Each part now uses its own.
- **Cancel and Back while a Take loads:** Both now work in the Library, and Escape closes the preview in Export-Prep. If you go to another page, a Take that loads or plays there ends, so its sound no longer starts later.
- **Long exports need little memory:** Before, RetakeForge loaded all the footage of an export at once. Three hours of 1080p video took about 11 GB, which could end the app or slow down the computer. Now it reads one second or so at a time. A recording that runs during an export no longer has to wait until the footage is loaded. It also goes on if the disk needs some seconds to save a part of it, where it could end before.
- **Long exports on Fedora and other Linux systems:** The working file of an export went to the system's folder for temporary files, which is often kept in memory, so an export of some hours could fail although the disk was empty. It now lies beside the recordings.
- **Too little space is said before the export begins:** RetakeForge names the drive, how much it needs and how much is free. If you close RetakeForge during an export, the export ends and its unfinished files are removed. Working files that a crash left behind are removed at the next start. After a crash, an unfinished video beside your own files stays, in a hidden folder that begins with ".retakeforge-export".
- **Damaged footage ends an export with a clear message:** If some of the footage of an export cannot be read, RetakeForge says so and saves no video. An older video with the same name stays as it is.
- **RetakeForge says when it stops recording:** If the disk filled up during a Take, the page went on showing REC and "saved" although nothing was saved any more. Now recording ends at once, and a message says why and up to which time your footage is saved, for example "Recording stopped because the disk is full. Saved up to 0:09." It stays until you act. Other reasons, such as a computer that cannot keep up, are named too. Recording ends when less than 8 MB are free, so that the project itself can still be saved.
- **Go on after a full disk:** Make room and press Start Recording. This begins a new Take, and the stream in OBS can keep running. Before, you had to restart the stream. If a write broke off in the middle, RetakeForge continues in a new file, and the footage before it stays as it was.
- **A warning before the disk is full:** Once per recording, a short message says when the disk has room for less than about 10 more minutes at the present bitrate.
- **Undo keeps your footage:** Undo and Redo could shorten a Take to the length it had at the time of the undone step, or remove it. Everything recorded after that step now stays.
- **A full disk no longer damages the project file:** The new version is written completely before it replaces the old one. Saves also happen in order, so an older version never replaces a newer one. If only the backup of a project is left, RetakeForge opens that.
- **Footage on Windows:** Reading an older Take, for example for a transcript, could change the place where the next recording was written. Every part is now written exactly where it belongs.
- **Quitting while you record:** If you close RetakeForge in the middle of a Take, it now ends the recording first and waits up to about 10 seconds for the disk. The Take then has everything up to the moment you closed it.
- **A slow disk under your projects:** Saving the project no longer holds up the recording.
- **Damaged footage files:** If a file is damaged in the middle, RetakeForge leaves it as it is, says how many Takes are affected and never gives their numbers to a new recording. An export only uses footage of the right recording.
- **No "LIVE" without video:** When OBS stops, the page says "No video" and what to do. If you had paused, it no longer offers Resume. When the video comes back, it says that you have to press Start Recording. After a restart of the stream, the picture no longer stays on the old video.
- The Back menu in Replay keeps the same button selected when Live Delay stalls briefly.
- The Quick Export menu opens above the action bar, even in the smallest window. You can use the arrow keys to choose an item and Escape to return to the button.
- You can save a new video on drives that support ordinary renames but do not support hard links or renaming without replacement.
- The welcome window starts with keyboard focus on “Create my first project” so you can press Enter to begin.
- When you Tab to a rename button, the pencil and its focus ring are now visible.
- If you try to undo an edit while recording or paused, the button and shortcut now explain that you need to stop streaming in OBS first.
- Each Segment now shows the combined time of all its Good Takes, just as Export-Prep does.
- A failed export leaves an existing video intact. Export-Prep and Quick Export keep the reason visible and tell you which drive needs space. Saving through a symbolic link now updates the video without replacing the link.
- Export-Prep and Quick Export now explain how to include a Take before asking for a file name if there is nothing to export.
- The first recording guide now shows when to click Start Recording in RetakeForge and how to connect the optional OBS controls.
- **A minute of recording counts as a minute:** The timer in RetakeForge left out the last picture before each keyframe. With the recommended settings it fell behind by about two minutes per hour, and so did the length of Takes and the total in Export-Prep. A stream that began after "Start Recording" also counted two seconds that did not exist. Takes recorded before this update keep the length they were stored with, so an old hour still says about 58 minutes. Their export is right.
- **Chapters begin where their part begins:** In an exported file, the later chapters started too early, up to about two seconds in a file of 90 seconds. Now each one begins at the first picture of its part, and a promoted marker sits on the picture you marked. If a marker and a part begin at the same moment, the chapter has the name of the part. This also works for projects recorded with an older version, and exporting does not change them.
- **Takes with different OBS settings:** If you export Takes together that were recorded with different settings, for example another picture size, RetakeForge now says that parts of the video may not play. The file now uses the settings of its own footage. Before, it could get those of the running stream.
- **The exported file is as long as its pictures:** It was about one second per 90 seconds too short, because the last picture before each keyframe was cut to a thousandth of a second. Footage without a cut now keeps its original timing. At a cut, the last picture may stay up to about 25 milliseconds longer so that the sound before and after the cut does not overlap. Sound and picture always move together. Parts that come from different OBS sessions or were put in another order never overlap.

## [0.1.0-alpha.18] - 2026-12-29

### Added
- **The camera is on the start screen:** When RetakeForge Replay opens on a screen that nobody else sees, it shows the camera as it is now, large and moving. The video from OBS is shown the same way. When Live Delay starts, this picture moves into the corner and leaves about 10 seconds after the delayed video began. Two switches in the settings turn off the picture before the start and keep the one in the corner. Replay now opens the camera with its window, and closes it as soon as the window is hidden, others may see the screen or you choose another source. On a mirrored screen the picture never appears, and one line says so.
- **Undo:** For about 10 seconds after a press, "Undo" stands at the bottom right and takes it back. That works for "Start the delay", "Play from here", "Same as before", Stop and the way from Look-Back to Live, also if the press came from a remote, the keyboard or a phone. Everything is as it was before: the same held moment, the same delay, the same place in Look-Back. While "Undo" is there, Back and Escape do the same, and after that they mean what they always did. If the camera has started again meanwhile, Replay says that the moment is gone. A saved clip is never undone. So that Stop can be taken back on a screen that others may see, the camera stays open for these 10 seconds there.
- **Same as before:** After the first time, a second button offers the length of the last delay, for example "Same as before, 7 seconds late". It then starts by itself after that time. Replay remembers the length when you close it. If you used 12 or 45 seconds before, that is what it offers.
- **Replay keeps a log on your computer:** If the camera, playback or Save has a problem, the log leads to the cause. It holds no clip names, pictures, codes or addresses, and it is never part of a problem report.

### Changed
- **You choose the delay by waiting:** "Start the delay" holds the moment you press it. When you are ready to watch, press "Play from here, 7 seconds late". The number is the time that has passed, and it becomes the delay. Any length from 4 to 45 seconds works, so the choice between 12 and 45 seconds is gone. If you press earlier than 4 seconds, it plays as soon as it can. If nobody presses, it starts by itself at 45 seconds. This works the same way on a mirrored screen, without a picture until the delayed video begins.
- **A calmer start screen:** The headline and the explanations are gone. The buttons and the name of the camera stand in one row at the bottom, and a click on the name opens the camera choices. The settings for the countdown and for when the video starts are gone too, because there is only one way now. The countdown still appears when Live Delay starts again by itself, for example after the computer slept, and it then names the time you really wait.
- **The live picture in the corner:** The small buttons on the picture, "Hide live" and its counterpart, are gone. The picture leaves by itself about 10 seconds after the delayed video begins. If you turned on "Keep the live picture in the corner", "Hide live" and "Show live" stand beside "Saved clips", and in the menu that Back opens. If you had chosen to show it only until the delayed video starts, it now stays for those 10 seconds too.
- **Nothing to play yet:** If no video has arrived from the camera or OBS, "Play from here" stays pale, and the bar says what it waits for.
- **Stop goes back to the camera:** If you press Stop while a moment is held, you are back on the start screen at once.
- **The name of a camera appears once:** Linux often says it twice, for example "Desk Cam 2: Desk Cam".
- **The bar says how far back you are:** In Look-Back, the bar at the bottom now shows the position beside "-10s", for example "31 s back". The label at the top left only says "Look-Back". It shows the number only while the bar is hidden. The remote on the phone uses the same words.
- **The strip always ends at "Now":** A small arrow on the strip marks the picture you see. The strip now shows all the video that can still be saved. Before, it jumped to another part of the video when you went back more than about 24 seconds, and its right end was then no longer the newest video.
- **Less text in the bar:** The time marks are short, for example "10 s" instead of "10s earlier". Text that only repeated what the buttons show is gone. "Drag an edge to change the clip." shows for eight seconds in all, and goes for good as soon as you change a clip.

### Fixed
- **Look-Back no longer goes dark between pictures:** After "-10s", a new speed, a press on the strip or "Live", the last picture stays until the next one is ready. If that takes longer than about a second, the bar says "Loading...". The buttons keep their place, also on the way back to Live, where the bar used to disappear behind a waiting screen.
- **Quick presses count:** Several quick presses of "-10s" on a keyboard or remote could be lost while the picture changed. Now each one counts, and different buttons in quick order do the same as they do slowly. A press on the way back to Live waits for the picture, and Back takes it back.
- **Save keeps the part you see:** If you press Save while the next picture still loads, Replay saves the part that is marked at that moment. This also works on the way back to Live, while the label says "Going to Live".
- **Messages about a Save fit in the bar:** At some window widths, a long message ran into the time marks above it.
- **Less memory over a long practice on Linux:** With the live picture kept in the corner, Replay used more and more memory over the hours. It now gives most of it back to the system. In our test it still grew by about 50 MB an hour, where it was about 160 MB before. If that causes trouble on your computer, start Replay with `MALLOC_MMAP_THRESHOLD_=` in front of the command to turn the setting off.

## [0.1.0-alpha.17] - 2026-12-28

### Added
- **Everyone can use a camera in Replay without OBS:** Until now, the installed app could only show the video from OBS. Now a camera that is plugged into the computer works too, and "Change camera" is there for everybody. If video is already arriving from OBS, Replay keeps using OBS. Otherwise it uses the camera. If OBS begins to send or a camera is plugged in while the start screen is open, Replay follows, unless you chose something yourself. If Live Delay last showed the video from OBS, the next start begins with OBS again. On Windows and macOS, choose "Look for cameras again" after you plug one in. Nothing changes while Live Delay runs. This has been tried with a virtual camera on Linux only, and not yet with a real camera.
- **Replay says when FFmpeg is missing:** A camera needs the FFmpeg program, version 5.1 or later. If it is missing or too old, the start screen says so and names the way to get it on your system. The video from OBS works without it.

### Changed
- **The camera test accepts a normal webcam:** The test of one minute failed when a single picture came a thousandth of a second early or late, although Live Delay evens that out. It now fails only for what would disturb Live Delay: missing pictures, a slow camera or a wrong keyframe distance.
- **Replay stays open when another program uses the connection for OBS:** It used to close without a word if port 1935 was busy, for example because RetakeForge was open. It now says so, and OBS can connect as soon as the port is free.
- **A busy port is noticed on Windows:** RetakeForge and RetakeForge Replay could both open port 1935 there, and the video from OBS went to one of the two. RetakeForge now takes the next free port, and Replay says that the port is busy.
- **The start screen says what it does:** The headline in RetakeForge Replay is now "This screen shows the camera 12 seconds late". One line names the camera in the same size as the other text, so it can be read on a TV. If no camera is found, the screen says so and offers "Look for cameras again".
- **Camera choices in their own window:** "Change camera" opens the list of cameras, which now also contains the video from OBS. The picture quality is chosen automatically unless you pick one there. The one minute test of the camera moved into this window and is now called "Test the camera". Closing the window stops the test. On a remote, Up from Start goes to "Change camera".
- **Plain words in the Replay settings:** "Ring" is now "Show a countdown", and "Held frame" is now "Show the camera picture". The three choices that only work with the camera picture appear below it and are hidden otherwise, because they did nothing with the countdown.
- **The waiting screen says what happens next:** With the camera picture, it says when the delayed video starts. The button is now "Start now, about 7 seconds late", because the time you have waited becomes the delay.
- **Clearer names in the menu with three dots:** Settings, Use a phone as the remote, Report a problem, Share clips and Updates. "Review saved clips" is now "Saved clips", as during Live Delay.
- **The window frame on Linux comes from your desktop:** With the .deb and .rpm on Wayland, desktops such as KDE Plasma now draw the title bar themselves, as they do for other windows. Until now the app drew its own. RetakeForge and RetakeForge Replay are now two separate programs for the desktop, each with its own name and icon. The AppImage still draws its window the way it did.
- **Sharing asks who agreed, every time:** When you share a clip, nothing is filled in anymore. You choose one of three answers for each share: "I am the person in it", "A parent or guardian agreed" or "The adult in it agreed". Until now "my own footage" was already chosen, so a wrong reason could be sent by not looking. Another clip and the next share ask again. "Allow download" also goes back to what is stored for each person, which is off unless you allowed it for that computer.
- **Sharing says when the other person can see the clip:** The window now says that the other person can only see a clip if they may save a copy, because this version cannot play a received clip.
- **Newer app framework:** RetakeForge now uses Tauri 2.13. Building it yourself needs Rust 1.94 or newer.

### Fixed
- **Replay remembers your settings:** What you chose in the settings of RetakeForge Replay was gone after you closed it. For example, "Show the camera picture" went back to the countdown. All of these choices now stay, also "12 seconds late" or "45 seconds late" on the start screen. Replay keeps them in a small file on this computer. If a choice cannot be saved, Replay says so where you made it. If the file is damaged, Replay starts with the normal settings, and Save always keeps the last 6 seconds until you choose something else. The names of your clips and notes that you did not save are still never kept by the window.
- **The address for OBS is always the real one:** The welcome window showed port 1935 even if that port was busy and RetakeForge used another one. Every window now shows the port that is really open, also if it changes while the window is open. Until RetakeForge knows the port, it says that it is getting ready for OBS. If no port can be opened, it says that other programs use the ports, and it connects by itself once one is free.
- **No invented figures on the export page:** It said "1080p", "30fps" and "~272 MB estimated" for every project. These figures were never measured, so they are gone.
- **Warnings name what exists:** The warning about another port now names the button in the OBS menu by its real name, and says that OBS has to be connected for it. The part of the menu with that button is then already open. The warning about busy ports no longer asks you to close another RetakeForge window, to quit or to restart Windows, because none of that was needed.
- **The example in the sharing window is a computer:** It named a phone, but only a computer with RetakeForge can receive a clip.
- **Replay comes back by itself on a Mac:** If macOS ends the page of Replay, for example because memory runs out, the window used to stay blank until you closed it. It now loads its page again.

## [0.1.0-alpha.16] - 2026-12-27

### Fixed
- **The phone keeps its buttons on the way back to Live:** When Look-Back ended, the buttons on the phone went grey for a moment while the live picture started again, and a quick press was lost. They now stay on, and the press waits for the picture. If no picture comes within about a second, the phone says so and switches them off.
- **A Save on the phone never keeps other video:** If the camera or OBS started its video again while the phone had no connection, a waiting Save could keep a different moment. Now nothing is saved then, and the phone says "Nothing was saved. The TV picture changed before the clip was ready." The same happens if the saved clips are opened on the TV first. A phone page from before this update cannot make new clips. Load it again.
- **Save right after unlocking the phone keeps what is on the TV:** The page still knew the picture from before the phone was locked, so a quick press kept old video. The phone now asks the TV first, also if someone else has looked back or changed the delay. If it cannot reach Replay, the clip is only made if the TV was still in the same Live Delay when the phone came back. Otherwise the phone says that nothing was saved.
- **The phone saves the part that is marked on the TV:** While a part was chosen in Look-Back, the phone kept the last 6 seconds instead. Its button now names the length of the marked part and saves exactly that.
- **Every press on the phone gets an answer:** If the network is slow, the phone says that it waits for the TV. If no answer comes, or the TV did not take the press, it says so, also while a clip is being saved. Until now such a press just disappeared.
- **Quick presses arrive in their order:** Two quick presses of "-10s" now both count, also while the picture is still changing, and "Live" is always the last word if you pressed it last. Two phones that press Pause at the same moment no longer undo each other.
- **The phone finds its way back by itself:** After a lock, a change of network or a sleeping computer, it notices within about 10 seconds that the connection is dead, and right away when you look at it again. Old connections no longer keep it out for minutes.
- **The phone says what the TV shows:** It no longer claims that Live Delay runs while it is stopped, while saved clips are open or while no usable video arrives. An old QR code now leads to the page for the code, and a phone that was disconnected says what became of its open Save.

## [0.1.0-alpha.15] - 2026-12-26

### Fixed
- **A double click on Save makes one clip:** A double click, a button that bounces or a key that is held down used to keep two almost identical clips. A press less than 0.7 seconds after the last one now belongs to it, also on the phone remote. If you pressed anything else in between, or if nothing was saved, the next press always counts.
- **A Save during another Save is no longer lost:** If you jumped to another moment and pressed Save while a clip was still being written, the second press was lost without a word. It is now saved right after the first clip, and the message says how both ended. If two clips are already on their way, Replay says that the last press was not saved.
- **A press of Save belongs to the picture you saw:** If the controls were hidden and you looked back right after pressing Save, the clip was sometimes not saved. Replay now keeps the moment of the press, also if something else is on the screen by then. If one of two presses could not be saved, the message says so, and no longer that nothing was saved.
- **More patience after quick arrow presses:** In an older version, pressing Up and then Left twice quickly could lose the part you chose and go back to Live Delay. The player now waits up to a second for a busy computer instead of giving up at once. The older fault could not be repeated with recent versions.
- **A trim is saved exactly as it is shown:** A clip can only be cut at certain pictures, so a saved trim could be longer than the screen said. The handles, the times and the buttons now only use places where the clip can really be cut, and each button says how far it goes. The phone remote also names the length that Save really keeps.
- **The panel no longer stays over the picture under a resting mouse:** After a few seconds without movement it goes away, as it does everywhere else, and comes back with the next movement. It stays while you change a part, while a chosen part is not saved yet and while a clip is being saved. If the mouse still lies on a button, a click presses that button as usual. With a finger, the first tap only brings the panel back. Until now it could also press the button that appeared under it.

## [0.1.0-alpha.14] - 2026-12-26

### Added
- **Saved clips with only a TV remote:** In RetakeForge Replay, the arrows now choose a saved clip, OK plays it and Back goes back one step. The newest clip is chosen first, or the one you just watched, and clips are shown larger while you use a remote. The search, the filters and the editing buttons return when you move the mouse.
- **A saved clip can fill the whole screen:** A clip that you open with the remote takes the whole TV. OK pauses and plays, and Left and Right change the clip. Down leads to a few large buttons, for example for half and quarter speed. They go away by themselves. Nothing there can change, share or delete a clip. A click with the mouse still opens the page with the editing tools, which now has a "Full screen" button.
- **Start and stop with only a TV remote:** The start screen, the waiting screens and the screen after a stop now always have one selected button with a thick ring, and the arrows and OK work there. On the start screen, OK starts, Left and Right pick 12 or 45 seconds, Down goes to the saved clips when they may be shown, and Up goes to the camera and the menu with three dots. A second OK right after a screen changes does nothing, so a double press never stops what you just started. The windows over the start screen, such as Updates and Pair phone, work in the same way. With a mouse, no ring appears.
- **A small menu on Back:** While Live Delay plays, Back opens a menu with "Keep watching", "Saved clips" and "Stop Live Delay". The delayed video, recording and saving go on behind it. Back closes the menu, and it closes by itself after 20 seconds. Stopping goes straight to the start screen, also with video from OBS. In Look-Back, Back still returns to Live first, and if a key brought up the controls, Back hides them first. Where saved clips may not be shown, the menu says so. If a remote sends one press as a key and as a mouse button, the menu still opens and closes only once. This works with Back on a remote, Escape, Backspace, the side button of a mouse and Alt+Left. Automated tests cover it, but nobody has tried it with a real remote and TV yet.
- **Setting for a TV that is the only screen:** "Show saved clips when a TV is the only screen" is in the start delay settings. It is off at first and is stored on this computer. It never shows anything on a TV that mirrors another screen.

### Changed
- **Clearer words before the video starts:** The start screen says what Live Delay does, and names the display in the corner. While Live Delay gets ready, it counts down to the start. If no video arrives from OBS or the camera, it says what to do.
- **Saved clips are closed when a TV is the only screen:** If you use Replay on a computer whose only screen is a TV, you can no longer open your saved clips there until you allow it once. Until now everyone in the room could see them. The start screen now says why they are closed and has a button that opens the new setting. Your clips are still there, and saving works as before. Remote sharing on such a computer waits for the same setting. If you turn the setting off, or plug in or mirror a second screen, open clips close at once. Replay counts a screen as a TV if it is connected through HDMI and measures about 32 inches or more, or does not report its size. With other connections it needs about 40 inches. macOS does not say how a screen is connected, so there every external screen of about 32 inches or more counts, except those made by Apple. A large monitor can therefore be taken for a TV, and a small TV for a monitor.
- **"Let people adjust clips on the TV" also counts on such a computer:** Until now, turning it off had no effect when the TV was the only screen.

### Fixed
- **Back works at once after "Edit details in Forge":** If you had opened Clip Info before, the first press of Back seemed to do nothing, because it closed a panel that was not on the screen.
- **You can always leave the closed saved clips:** If the screen stopped being private twice while an unsaved pack note was still coming back, "Back to camera" did nothing. It now works, and Replay offers the note again next time.
- **Escape stops an export that is still being prepared:** Before, it did nothing until the question about the copy appeared.
- **Long lists of clips no longer keep loading pictures:** After you had scrolled past about 96 saved clips, Replay loaded the same small pictures again and again and slowed the computer down. It now loads only those near the part you see.
- **Every press of Save ends with a message:** If Live Delay stopped right after a press, the press could be lost without a word. Replay now says that the clip was saved, or that nothing was saved and why. The message also stays readable over the menu.

## [0.1.0-alpha.13] - 2026-12-26

### Changed
- **The Updates window uses plain words:** It now starts with your version, says whether there is a newer one, and shows one next step. Before each step it says what will happen, including what you must do yourself on Windows, macOS and with a `.rpm` or `.deb` package. Refusals and errors explain what went wrong and what to do. The update address, the folder or USB option and the file details moved to a closed section for technicians.

### Fixed
- **The app no longer closes by itself during a long practice:** On Linux, Replay could disappear after some minutes, mostly while clips were being saved. Part of the window library counted copies of the app window in a way that is not safe when several things happen at the same moment, and the app then ended. Clips that were already saved were not affected. Windows uses the same library code and gets the same correction.
- **The Back button of a mouse no longer ends Live Delay:** Pressing the side button of a mouse, or choosing Back in the menu of the right mouse button, stopped Live Delay. Back now does nothing during Live Delay. In Look-Back it returns to Live, and in the saved clips it goes back one step. The same applies to Alt+Left and to a Back key. The web browser menu no longer appears in RetakeForge and RetakeForge Replay, except in text fields, where you can still cut, copy and paste, and on selected text, which you can copy.
- **Start again after Live Delay has stopped:** With video from OBS, the screen "Live Delay stopped" asked you to restart the app. It now has a "Start again" button for every video source. The button opens the start screen, so you can check the screen before you start.
- **Unsaved titles and trims are no longer lost:** If you typed a title, tag or note, or changed a trim, "Back to camera" threw it away without a word. Leaving a clip now asks first, with "Save and leave", "Leave without saving" and "Stay". Closing the window asks too. If saving fails, your changes stay and the message says why. "Library", "Previous", "Next" and "Watch" are no longer greyed out while something is not saved.
- **Unsaved changes survive when the saved clips have to close:** The saved clips close at once when their screen is no longer private. Replay now keeps your unsaved changes until you close the app, and offers them when you open the saved clips again.
- **Save no longer gets stuck:** If you pressed Save while Replay was busy for a moment, Save stayed grey until someone clicked a small link in the corner, and the clip could be lost. Replay now keeps trying by itself until the clip is saved, its video has left the 60 second buffer or Live Delay is stopped, and it never makes a second clip from one press. If nothing was saved, the panel says so and Save works again right away. This also applies to Save on the phone remote.
- **A part that is too large says so:** At a very high video quality, a long part could be too large to save, but Replay only said that it was busy. It now asks you to choose a shorter part.
- **A chosen clip plays until it is really gone:** While you repeat a part of the recent video in Look-Back, its oldest seconds slowly leave the buffer. In slow motion, Replay could then hide the picture and go back to Live with "That moment has passed", although part of the clip was still there. It now plays the part that is left, and Save keeps exactly that part.
- **Slow motion no longer ends the replay:** On Linux, choosing half or quarter speed could send Look-Back straight back to Live, because the video player stops for a moment when the speed changes. Replay now waits for it.
- **Letting go of an edge early plays the clip:** If you let go of the strip before Look-Back had opened, the picture could stand still instead of repeating the part you chose. It now plays.
- **A channel without any version is no longer shown as a network error:** If there is no Stable or Beta version to offer, Check now says so.

### Removed
- **"Apply after practice ends":** This button saved a choice that nothing acted on. Updates still wait during practice, and you install them yourself afterwards.

## [0.1.0-alpha.12] - 2026-12-25

### Fixed
- **Live Delay keeps going when OBS or a camera skips a frame:** One skipped video frame could end Live Delay with "Live Delay is unavailable on this setup", and one late frame could hide the picture for a minute. Late or skipped frames now play as slightly longer ones, for gaps of up to 0.2 seconds, in Live Delay and Look-Back. After a longer fault, Live Delay fills its delay with new video and comes back by itself. If the video format changes to one it cannot use, it says so and keeps checking.
- **The "Held frame" start view keeps running:** Live Delay no longer starts over about a minute after a held start.
- **Saving a clip with a skipped frame:** Save no longer refuses a clip because the sender skipped a frame inside it.
- **Black picture after a chosen replay runs out:** If you picked a part in Look-Back and left it, Replay returned to Live after about 45 seconds, but the picture could stay black until someone opened Look-Back again. Live Delay now shows its picture again.
- **In-app updates from GitHub:** Checking for an update never finished in earlier versions. The window kept saying it was checking, and no update arrived. The check, the download and the signature check now work with the real GitHub release. Versions up to `v0.1.0-alpha.11` cannot update themselves, so download the next version by hand once.
- **Updates on slow internet:** A download no longer fails after two minutes. It stops only when no data arrives for 30 seconds. If something goes wrong inside the update task, the window says so instead of waiting.
- **Clip sharing through an HTTPS mailbox:** Sending to some mailbox servers could stop for the same reason as the update check.
- **Smoother repeat when choosing a clip:** When a chosen clip restarts in Look-Back, Replay now keeps that clip in memory and jumps straight back to its start instead of clearing and reloading the video player on every loop. The last frame stays painted across the jump so the picture does not blink, and playback still falls back to a full reload if the clip's start no longer fits in memory or stalls.
- **Leftover files after a crash during Save on Linux:** If Replay crashed while creating its clip library or writing a clip record on Linux, an unfinished temporary file could stay behind in the library folder or stop a brand-new library from opening. Replay now removes only its own small, unfinished temporary files on startup, leaves symlinks, directories, foreign files and finished clips untouched, and keeps Check / Retry working with the same save operation.

## [0.1.0-alpha.11] - 2026-12-25

### Added
- **The screen stays on during Live Delay:** While Live Delay fills, plays or comes back by itself, RetakeForge Replay now asks the computer to keep its screen on and not to sleep or lock by itself, as a video player does. Normal power settings return when you stop Live Delay, open the saved clips or close Replay, and also if Replay crashes. After 15 minutes without delayed video, for example because OBS is closed, the screen may go dark again. Closing a laptop lid, choosing Sleep and locking the screen work as before. Tests on GitHub's Windows and Mac computers read the request back from the system, and tests with the real power services of KDE Plasma and GNOME showed that the computer no longer tries to sleep. Nobody has watched a real screen for hours yet. After a crash on KDE Plasma, the computer may stay awake until someone touches it.
- **Live Delay starts again after the computer sleeps:** If Live Delay was running when the computer went to sleep, RetakeForge Replay now starts it again after the wake, with the same camera, setting and delay. The delay fills with new video first. Replay does this only on the same screen in the same role, shared TV or private Desk. If the screen or the camera is not back yet, it says what it is waiting for and tries again for up to five minutes. You can stop it at any time. If a person had stopped Live Delay or opened the saved clips, nothing starts by itself. If your video comes from OBS and does not return, stop and start streaming in OBS. Automated tests with a simulated sleep cover this, but nobody has tried it with a computer that really slept yet.

### Fixed
- **Video from before a sleep:** Replay no longer treats video from before a sleep as part of the video that follows it, so Live Delay, Look-Back and saved clips never cross a sleep.

## [0.1.0-alpha.10] - 2026-12-25

### Added
- **Saving clips on Windows and macOS:** RetakeForge Replay can now save clips there, and you can watch and trim them in the private screen. "Saved clip" appears only after the clip has been written to the drive, and only your account can open it. If the app crashes during a Save, you find either the whole clip or none. Automated tests on GitHub's Windows and Mac computers cover this, but nobody has tried it on a physical Windows PC or Mac yet. Exporting a copy and Domain Packs still work on Linux only.
- **Clip folders that sync are refused on Windows and macOS:** Replay does not save into the usual folders of OneDrive, iCloud, Dropbox or Google Drive, because saving a clip is not permission to upload it. It says so on screen.
- **See and change what Save keeps:** In RetakeForge Replay, a strip now comes up with the controls and marks the part of the recent video that Save will keep. Press Save once to keep it. A press that comes a moment too early, while Look-Back is still opening, is kept and saved as soon as it can be. To change the clip, drag either edge or the middle, or use the arrows and OK on a remote: Up, Left, Down, OK saves a clip that starts a second earlier. The chosen part plays on repeat until you save it or go back to Live. Edges move about a second at a time, because that is where the video can be cut without changing it. The longest clip is still 12 seconds.
- **Setting for the shared TV:** "Let people adjust clips on the TV" is on by default, next to the other start delay settings. Turn it off for busy practices. One press of Save still works.

### Changed
- **One strip instead of Frames:** The strip also replaces the Frames filmstrip. Press or drag it outside the marked part to look back. Frames is still there when adjusting is off or saving is not available.
- **Length in the save message:** After a Save, Replay now also says how long the saved clip is.

### Fixed
- **Look-Back dropping to Live after a few quick steps:** On Linux, pressing Left three times could send Replay back to Live. The video player had failed, not the recording. Replay now starts a new player at the same moment.
- **Live Delay stopping for good after repeated video problems:** If the video player failed three times within a minute, or the app was slow to answer once, Live Delay stopped until someone started it again. It now waits a few seconds, says so on screen and starts again by itself with the delay you chose. If it keeps failing, it waits longer between tries, up to 30 seconds. You can stop it or switch the camera at any time.
- **Returning from Look-Back on a slow computer:** If the switch back to Live Delay took longer than a second, playback stopped for good. It now comes back by itself too.

## [0.1.0-alpha.9] - 2026-12-24

### Fixed
- **Live Delay losing its picture on Linux:** Each time Replay changed the playback speed to keep the delay accurate, the picture could go blank for a moment, and on a busy computer playback could stop. Replay now starts closer to the right delay and changes the speed far less often. A picture that has been frozen for 250 ms is still hidden.

## [0.1.0-alpha.8] - 2026-12-24

### Added
- **List of bundled software in the AppImage:** `BUNDLED_SOFTWARE.txt` names every library in the file with its version, licence and a link to its source code. The build stops if a library is missing from the list.

### Changed
- **Playback check before every release:** The AppImage must now show delayed video on clean Fedora and Ubuntu systems too, or the release is not signed.

### Fixed
- **Video in the AppImage:** It now includes H.264 and AAC decoders, so Live Delay and video previews play on Fedora, Ubuntu and similar systems, with NVIDIA graphics too.
- **AppImage closing at start:** It no longer brings an old Wayland library that current graphics drivers reject.
- **FFmpeg and OBS started from the AppImage:** They now run with your own system settings. Before, they could load old libraries from the AppImage, and on Fedora MP4 export and opening OBS from Flatpak failed.
- **Live Delay from the `.deb` on Ubuntu 24.04 with NVIDIA graphics:** Delayed video never appeared with WebKit `2.52.6-0ubuntu0.24.04.1`, the version from Ubuntu's security updates. RetakeForge now sets what that version needs by itself. If you set `WEBKIT_FORCE_DMABUF_RENDERER` yourself, your value is kept.

### Known limits
- **NVIDIA together with Intel or AMD graphics:** If a screen is connected to the Intel or AMD card, as on most laptops, the `.deb` leaves WebKit's settings alone. If delayed video does not appear there, install all Ubuntu updates. This has not been checked on a computer with two graphics cards.
- **AppImage on Intel and AMD graphics:** It has been checked with the same graphics drivers drawing in software, not yet on a computer with an Intel or AMD graphics card.
- **Live Delay without hardware graphics:** On Linux, for example in a virtual machine, Live Delay can still stop within seconds, because drawing the video pauses too often. Use a computer with working hardware graphics.

## [0.1.0-alpha.7] - 2026-12-23

### Added
- **Fedora package:** A new `.rpm` for Fedora installs the H.264 and AAC decoders that Live Delay and video previews need.
- **RetakeForge Replay in the app menu:** The `.rpm` and `.deb` add a separate menu entry for Replay.
- **Playback check before every release:** The finished `.rpm` and `.deb` are installed on clean systems and must show delayed video before a release is signed.

### Fixed
- **Video on a fresh Ubuntu or Debian install:** The `.deb` now installs the decoders it needs. Before, video could fail unless they were already there.
- **Starting Live Delay with slow graphics:** Replay no longer gives up on a video player that is still starting, for example in a virtual machine without hardware graphics. It shows "Starting delayed video" until the picture moves steadily. If video never starts, it stops and says so.

### Known limits
- **AppImage:** It cannot play video on Fedora and similar systems, because it does not include video decoders yet. With some graphics drivers it does not open there at all. On Fedora, use the `.rpm`.
- **Live Delay without hardware graphics:** On Linux, for example in a virtual machine, Live Delay now starts but can still stop within seconds, because drawing the video pauses too often. Use a computer with working hardware graphics.
- **In-app updates on Linux:** These deliver the AppImage. If you installed the `.rpm` or `.deb`, install the newer package from GitHub Releases instead.

## [0.1.0-alpha.6] - 2026-12-23

First public alpha release of **RetakeForge** and **RetakeForge Replay**. RetakeForge ships one desktop binary with two isolated profiles: a non-destructive creator recorder for OBS Studio that rewinds live takes and exports codec-copy MP4 files with chapters, and a sport-agnostic local delayed playback app (Replay) with hands-free Live Delay, temporary Look-Back, local Save and Private Review (Linux only for now), optional Diving Forge metadata, and optional end-to-end encrypted Remote Clip Sharing. Prebuilt installers do not bundle FFmpeg or OBS Studio.

### Added
- **Two desktop launchers in one binary:** Separate RetakeForge (`--launcher studio`, default) and RetakeForge Replay (`--launcher replay`) profiles with independent windows and single-instance locks.
- **Creator Mode and OBS controls:** Non-destructive OBS RTMP ingest, keyframe-aligned rewind and pause/resume, Segment and Take browser, codec-copy MP4 export with chapter metadata, rebindable in-app and OS-global hotkeys, OBS WebSocket v5 scene slots and read-only diagnostics, and Linux virtual camera monitoring.
- **RetakeForge Replay (alpha):** Hands-free Live Delay, temporary Look-Back (`-10s`, 0.25x and 0.5x playback, keyframe filmstrip), explicit local Save and a Private Review gallery with non-destructive GOP-aligned trim and two-step local export (Linux only for now), local Wi-Fi Phone Remote controls, and Direct Camera capture for Linux V4L2 plus experimental Windows DirectShow and macOS AVFoundation adapters at 30 and 29.97 fps (Direct Capture currently records video with a silent synthetic audio track and no microphone capture yet).
- **Diving Forge Domain Pack:** Optional opt-in pack in Private Review for World Aquatics/FINA dive codes, board tags, coach notes, grouped back-to-back playback, and portable JSON/CSV note export.
- **Cross-platform display privacy checks:** Fail-closed display mirror detection on Linux, Windows (`QueryDisplayConfig`), and macOS (CoreGraphics) so Private Library stays closed when display privacy cannot be confirmed.
- **Remote Clip Sharing (alpha, optional):** Defaults to Local only and never shares a clip when saving. Supports two-step release confirmation on a private Desk, encrypted `.rfblob` sealing, trimmed GOP-aligned sharing without re-encoding, X25519 device pairing codes, resumable encrypted HTTPS mailbox uploads, local and mailbox clip receive into `received_clips/`, and opt-in direct peer handoff in custom `remote-share-iroh` builds (excluded from default installers).
- **Signed alpha update pipeline:** Opt-in Minisign-verified update checks (disabled by default) supporting GitHub Releases, local venue mirrors, and offline USB bundles.
- **Media backend selection:** Settings toggle for FFmpeg CLI (default), the experimental pure-Rust ArtCraft backend (included in default builds with the `craft-media` MP4 writer and `craft-video` H.264 and `craft-audio` AAC decoders, with validation and fallback to FFmpeg), and opt-in local Linux `media-libav` development builds.
- **Local crash diagnostics:** Bounded local crash records capturing version, platform, timing, sanitized source location, and thread-role bucket while excluding panic messages, backtraces, device labels, and user file paths.

### Security
- **Updates match their version:** RetakeForge now refuses an older signed installer that is offered as a newer version, for example from a tampered network mirror or USB drive.
- **Safer app window:** The window only runs code that ships with the app, and it can no longer choose which program to start.
- **Session files:** Saved sessions can only be opened from the app's own sessions folder.
- **Debugging commands:** Commands meant only for development are no longer in released versions.

### Changed
- **Choosing OBS:** If OBS is installed in an unusual place, choose it with a file picker. A location typed into an earlier version has to be chosen again.
- **Licenses:** Installers now include the RetakeForge license and third-party notices. Contributions no longer need a separate agreement.
- **Direct handoff codes:** In builds compiled with the opt-in `remote-share-iroh` feature, direct handoff codes reuse the sender's network port across restarts when available.

### Fixed
- **Saving clips in Replay on Linux:** A normal start of Replay can now save clips and find them again after a restart. Clips go to `retakeforge/dvr-library` and exported copies to `retakeforge/exports` in your user data folder. Remote Clip Sharing uses the same clip folder in both launchers. If the folder cannot be used, Replay says why.
- **Updates and phone pairing in Replay:** These no longer disappear when the clip folder is unavailable. They still need a display that is confirmed private.
- **Windows and macOS:** Replay now says plainly that saving and reviewing clips are not available there yet.
- **Live Delay video format:** Replay names a video format it cannot play and lists the OBS settings to use: 30 or 29.97 fps, 1-second keyframes, no B-frames and 48 kHz stereo audio.
- **Revoking during a mailbox upload:** Revoking a recipient's device while a clip is uploading now stops the release before granting access and asks the mailbox to delete the uploaded object.
- **Linux NVIDIA Wayland launch:** Applied explicit-sync guard for WebKitGTK on NVIDIA Wayland sessions unless overridden by the environment.
- **Playback and export reliability:** Fixed post-restart export sequence header fallback, MSE play/seek icon reconciliation, resident buffered range tracking, and OBS keyframe-interval diagnostics.
