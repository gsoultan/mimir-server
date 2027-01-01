#!/bin/sh
# Gets the public tables that `cargo run --example quality` scores models on:
# adult income and bike rentals from the UCI archive, and penguins.
#
#   scripts/quality-data.sh /tmp/quality
set -eu

dir=${1:?the folder to put the tables in}
mkdir -p "$dir"
get() { curl -fsSL --retry 3 -o "$dir/$1" "$2"; }

uci=https://archive.ics.uci.edu
get adult.data "$uci/ml/machine-learning-databases/adult/adult.data"
get bike.zip "$uci/static/public/275/bike+sharing+dataset.zip"
unzip -oq "$dir/bike.zip" day.csv -d "$dir"
rm "$dir/bike.zip"
get penguins.csv https://raw.githubusercontent.com/mwaskom/seaborn-data/master/penguins.csv
ls -l "$dir"
