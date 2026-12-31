Turn images into 3D models on your GPU machine, from any computer.

## Which file do I need?

Install the **generator** on the computer with the NVIDIA GPU and the **dev app** on the computer you
work on.

| | Generator | Dev app |
|---|---|---|
| Windows | `meshbridge-Generator_…-setup.exe` | `meshbridge_…-setup.exe` |
| Mac (Apple silicon) | `meshbridge-Generator_….dmg` | `meshbridge_….dmg` |
| Linux | `meshbridge-Generator_….AppImage` or `.deb` | `meshbridge_….AppImage` or `.deb` |

The `.msi` files are another way to install on Windows; you only need one of the two.

The apps aren't signed by a registered developer, so Windows and macOS warn you the first time. The
[install steps](https://github.com/GiwinEdwin09/meshbridge#install) show how to allow them, pair the two
apps and add a model.

## What it does

- Makes untextured 3D models from a photo with Hunyuan3D 2 mini (Windows or Linux, NVIDIA GPU).
- Gets models ready for Roblox: fewer triangles, one material and a size in studs (needs Blender).
- Shows the queue, progress and GPU load live, and previews the results.

## Not tested yet

- Hunyuan3D 2 mini and the Roblox step on Linux.
- Importing a finished model into Roblox Studio.
