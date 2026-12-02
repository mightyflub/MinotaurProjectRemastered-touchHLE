/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 *
 * Parts of this file are derived from SDL 2's Android project template, which
 * has a different license. Please see vendor/SDL/LICENSE.txt for details.
 */
package org.touchhle.android;

import android.content.SharedPreferences;
import android.content.res.AssetManager;
import android.os.Bundle;
import android.util.Log;

import org.libsdl.app.SDLActivity;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * A wrapper class over SDLActivity
 */

public class MainActivity extends SDLActivity {
    private static final String TAG = "MinotaurProject";

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        unpackBundledGames();
        super.onCreate(savedInstanceState);
    }

    /**
     * Minotaur Project Remastered: the games ship in the APK as
     * assets/games/*.ipa. Copy them into touchHLE_apps (where touchHLE looks
     * for apps) on first run and after each update, so the app works out of
     * the box. Games the player added themselves are left alone.
     */
    private void unpackBundledGames() {
        File base = getExternalFilesDir(null);
        if (base == null) {
            Log.w(TAG, "No external files dir; can't unpack bundled games");
            return;
        }
        File appsDir = new File(base, "touchHLE_apps");
        SharedPreferences prefs = getSharedPreferences("bundled_games", MODE_PRIVATE);
        int unpackedFor = prefs.getInt("unpacked_version_code", -1);
        boolean upToDate = unpackedFor == BuildConfig.VERSION_CODE;

        AssetManager assets = getAssets();
        String[] games;
        try {
            games = assets.list("games");
        } catch (IOException e) {
            games = null;
        }
        if (games == null || games.length == 0) {
            return; // A build without bundled games.
        }
        if (!appsDir.isDirectory() && !appsDir.mkdirs()) {
            Log.w(TAG, "Couldn't create " + appsDir);
            return;
        }
        byte[] buffer = new byte[1 << 16];
        for (String name : games) {
            if (!name.endsWith(".ipa")) {
                continue;
            }
            File target = new File(appsDir, name);
            if (upToDate && target.isFile()) {
                continue;
            }
            File temp = new File(appsDir, name + ".part");
            try (InputStream in = assets.open("games/" + name);
                 OutputStream out = new FileOutputStream(temp)) {
                int n;
                while ((n = in.read(buffer)) > 0) {
                    out.write(buffer, 0, n);
                }
            } catch (IOException e) {
                Log.w(TAG, "Couldn't unpack " + name, e);
                temp.delete();
                continue;
            }
            if (!temp.renameTo(target)) {
                target.delete();
                temp.renameTo(target);
            }
            Log.i(TAG, "Unpacked bundled game " + name);
        }
        prefs.edit().putInt("unpacked_version_code", BuildConfig.VERSION_CODE).apply();
    }

    @Override
    protected String[] getLibraries() {
        return new String[]{
            "SDL2",
            "touchHLE"
        };
    }
}
