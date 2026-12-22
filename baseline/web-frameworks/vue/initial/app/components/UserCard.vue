<script setup lang="ts">
defineProps<{ label: string }>();
function select() { return emitSelect(); }
function emitSelect() { return 1; }
</script>
<template><b @click="select">{{ label }}</b></template>
