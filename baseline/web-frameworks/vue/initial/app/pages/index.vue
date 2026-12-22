<script setup lang="ts">
import UserCard from '../components/UserCard.vue';
import { formatName } from '~/lib/names';
import { useRoute } from 'vue-router';
const props = defineProps<{ id: string }>();
const route = useRoute();
const label = formatName(props.id);
</script>
<template>
  <UserCard :label="label" />
  <base-button>go</base-button>
</template>
