@echo off
title plsBTC Command Center
cd /d "%~dp0"
node scripts/command-center.mjs %*
