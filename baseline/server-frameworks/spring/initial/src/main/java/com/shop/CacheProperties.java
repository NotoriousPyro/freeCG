package com.shop;

import org.springframework.boot.context.properties.ConfigurationProperties;
import org.springframework.beans.factory.annotation.Value;

@ConfigurationProperties(prefix = "shop.cache")
public class CacheProperties {
    @Value("${shop.cache.userToken}") private String token;
    @Value("${shop.missing}") private String missing;
    @Value("${shop.retryCount}") private int retry;
}
